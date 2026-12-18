//! The HTTP server: the behaviour of every operation in `api/openapi.yaml` (the generated
//! [`gen::Api`] trait), the WebSocket and MCP endpoints, and the web UI's files.
//!
//! People sign in with Google (OAuth 2.0) and get a session cookie; they reach the projects
//! they own or contribute to. Agents use one project with its agent token.

use crate::api::gen::{self, *};
use crate::app::{App, Ctl};
use crate::auth::{self, OAuthProvider, OAUTH_COOKIE, SESSION_COOKIE};
use crate::commands::{command_docs, safe_path};
use crate::db::{self, Db};
use crate::hub::Hub;
use crate::{devices, summary, tools};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{DefaultBodyLimit, FromRequest, Request};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode, Uri};
use axum::middleware;
use axum::response::{IntoResponse, Response};
use tower::ServiceExt;
use axum::{Json, Router};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tower_http::services::{ServeDir, ServeFile};

/// How the server was started.
#[derive(Clone, Debug)]
pub struct Config {
    /// Accounts (`daw.sqlite`), projects (`projects/<id>/`) and samples (`samples/<user>/`).
    pub data: PathBuf,
    /// The built web UI.
    pub web: PathBuf,
    /// This server's address as people reach it, e.g. `https://daw.example.com` (redirects,
    /// cookies, links handed to webhook receivers).
    pub public_url: String,
    /// The identity provider people sign in with; None means nobody can sign in.
    pub oauth: Option<OAuthProvider>,
    /// The bearer token of the admin API (`/api/admin/…`); None turns that API off.
    pub admin_token: Option<String>,
}

/// The shortest admin token the server accepts.
pub const ADMIN_TOKEN_MIN_LEN: usize = 32;

pub struct Server {
    pub cfg: Config,
    pub db: Db,
    pub hub: Hub,
    /// Tells live connections to close: a banned user's, or agents' after a token change.
    kicks: tokio::sync::broadcast::Sender<Kick>,
}

/// Live connections that must close now.
#[derive(Clone, Debug)]
enum Kick {
    /// Every connection of this user (banned).
    User(String),
    /// Every agent connection to this project (its token was replaced).
    Agents(String),
}

/// Who made a request.
#[derive(Clone, Debug)]
pub enum Who {
    User(db::User),
    /// An agent holding the agent token of this project.
    Agent(String),
    /// The holder of the server's admin token (admin API only).
    Admin,
}

impl Who {
    fn kicked_by(&self, k: &Kick) -> bool {
        match (self, k) {
            (Who::User(u), Kick::User(id)) => &u.id == id,
            (Who::Agent(p), Kick::Agents(pid)) => p == pid,
            _ => false,
        }
    }
}

/// A caller's standing in one project.
struct Access {
    row: db::ProjectRow,
    owner: bool,
    /// The name edits are labelled with.
    actor: String,
    user: Option<db::User>,
}

const LIBRARY_MAX_BYTES: usize = 200 * 1024 * 1024;
const IDLE_CLOSE: Duration = Duration::from_secs(10 * 60);

fn ie(e: impl std::fmt::Display) -> ApiError {
    ApiError::internal(e.to_string())
}

impl Server {
    pub fn open(cfg: Config) -> anyhow::Result<Arc<Server>> {
        std::fs::create_dir_all(cfg.data.join("projects"))?;
        std::fs::create_dir_all(cfg.data.join("samples"))?;
        let db = Db::open(&cfg.data.join("daw.sqlite"))?;
        let hub = Hub::new(&cfg.data, &cfg.public_url);
        if cfg.admin_token.as_ref().is_some_and(|t| t.trim().len() < ADMIN_TOKEN_MIN_LEN) {
            anyhow::bail!("the admin token must be at least {ADMIN_TOKEN_MIN_LEN} characters (e.g. `openssl rand -hex 32`)");
        }
        let (kicks, _) = tokio::sync::broadcast::channel(64);
        Ok(Arc::new(Server { cfg, db, hub, kicks }))
    }

    fn secure(&self) -> bool {
        self.cfg.public_url.starts_with("https://")
    }

    fn redirect_uri(&self) -> String {
        format!("{}/auth/google/callback", self.cfg.public_url.trim_end_matches('/'))
    }

    fn user<'a>(&self, who: &'a Who) -> Result<&'a db::User, ApiError> {
        match who {
            Who::User(u) => Ok(u),
            Who::Agent(_) | Who::Admin => Err(ApiError::forbidden("this needs a signed-in person, not an agent token")),
        }
    }

    /// The caller's access to a project: members and the project's agent; anyone else is told it
    /// does not exist.
    fn access(&self, who: &Who, pid: &str, headers: &HeaderMap, body_actor: Option<&str>) -> Result<Access, ApiError> {
        let missing = || ApiError::not_found(format!("no project \"{pid}\" among yours"));
        match who {
            Who::User(u) => {
                let row = self.db.project_for(pid, &u.id).map_err(ie)?.ok_or_else(missing)?;
                let actor = if u.name.trim().is_empty() { u.email.clone() } else { u.name.chars().take(60).collect() };
                Ok(Access { owner: row.role == "owner", row, actor, user: Some(u.clone()) })
            }
            Who::Agent(p) if p == pid => {
                let row = self.db.project_by_id(pid).map_err(ie)?.ok_or_else(missing)?;
                Ok(Access { row, owner: false, actor: actor_of(headers, body_actor, "agent"), user: None })
            }
            Who::Agent(_) | Who::Admin => Err(missing()),
        }
    }

    fn owner_only(&self, a: &Access, what: &str) -> Result<(), ApiError> {
        if a.owner {
            Ok(())
        } else {
            Err(ApiError::forbidden(format!("only the project's owner ({}) can {what}", a.row.owner.name)))
        }
    }

    fn app(&self, pid: &str) -> Result<Arc<App>, ApiError> {
        self.hub.get(pid).map_err(ie)
    }

    fn project_info(&self, row: &db::ProjectRow) -> ProjectInfo {
        let dir = self.hub.dir(&row.id);
        let song = match self.hub.peek(&row.id) {
            Some(app) => Some((*app.project()).clone()),
            None => std::fs::read_to_string(dir.join("project.json")).ok().and_then(|s| serde_json::from_str::<crate::model::Project>(&s).ok()),
        };
        let updated = song_updated(&dir, row.created);
        let bar = |p: &crate::model::Project| (crate::time::PPQ * 4 / p.time_sig[1].max(1) as i64 * p.time_sig[0] as i64).max(1);
        ProjectInfo {
            id: row.id.clone(),
            name: row.name.clone(),
            role: role(&row.role),
            owner: user_out(&row.owner),
            members: row.members,
            created: row.created,
            updated,
            tempo: song.as_ref().map(|p| p.tempo),
            bars: song.as_ref().map(|p| (p.length as f64 / bar(p) as f64).round() as i64),
            tracks: song.as_ref().map(|p| p.tracks.len() as i64),
        }
    }

    fn sample_file(&self, user: &str, id: &str) -> PathBuf {
        self.cfg.data.join("samples").join(user).join(format!("{id}.wav"))
    }

    /// Close projects left idle, every minute.
    pub fn spawn_closer(self: &Arc<Self>) {
        let me = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(60));
            loop {
                tick.tick().await;
                me.hub.close_idle(IDLE_CLOSE);
            }
        });
    }
}

fn user_out(u: &db::User) -> gen::User {
    gen::User { id: u.id.clone(), email: u.email.clone(), name: u.name.clone(), picture: u.picture.clone() }
}

fn role(r: &str) -> Role {
    if r == "owner" { Role::Owner } else { Role::Editor }
}

fn member_out(m: &db::MemberRow) -> Member {
    Member { id: m.id.clone(), email: m.email.clone(), name: m.name.clone(), picture: m.picture.clone(), role: role(&m.role), pending: m.pending }
}

fn sample_out(s: &db::SampleRow) -> Sample {
    Sample { id: s.id.clone(), name: s.name.clone(), seconds: s.seconds, channels: s.channels, sample_rate: s.sample_rate, bytes: s.bytes, created: s.created }
}

/// The name an agent's edits are labelled with: `actor` from the body, else the `X-Actor`
/// header, else `default`; letters, digits and a little punctuation, 40 characters at most.
fn actor_of(headers: &HeaderMap, body: Option<&str>, default: &str) -> String {
    let raw = body.map(|s| s.to_string()).or_else(|| headers.get("x-actor").and_then(|v| v.to_str().ok()).map(|s| s.to_string())).unwrap_or_else(|| default.to_string());
    let clean: String = raw.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' ')).take(40).collect();
    if clean.trim().is_empty() { default.to_string() } else { clean }
}

fn query_param(uri: &Uri, key: &str) -> Option<String> {
    uri.query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| auth::decode(v))
    })
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")).map(|s| s.trim().to_string())
}

fn text(s: String) -> Response {
    ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], s).into_response()
}

fn redirect(to: &str, cookies: &[String]) -> Response {
    let mut r = (StatusCode::FOUND, [(header::LOCATION, to.to_string())]).into_response();
    for c in cookies {
        if let Ok(v) = HeaderValue::from_str(c) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
    }
    r
}

/// A file name safe to keep: letters, digits, `.-_` (everything else becomes `_`).
fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let s: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    s.trim_matches('.').to_string()
}

/// The number of channels in a WAV file's header (1 when it cannot be told).
fn wav_channels(data: &[u8]) -> i64 {
    let mut i = 12;
    while i + 8 <= data.len() {
        let size = u32::from_le_bytes([data[i + 4], data[i + 5], data[i + 6], data[i + 7]]) as usize;
        if &data[i..i + 4] == b"fmt " && i + 12 <= data.len() {
            return u16::from_le_bytes([data[i + 10], data[i + 11]]) as i64;
        }
        i += 8 + size + (size & 1);
    }
    1
}

/// A WAV file's waveform: the absolute peak (0..1) of up to 2000 bins. Cached per file and mtime.
async fn peaks_of(full: PathBuf) -> Result<Peaks, ApiError> {
    type Cache = std::sync::Mutex<HashMap<PathBuf, (std::time::SystemTime, Peaks)>>;
    static CACHE: std::sync::OnceLock<Cache> = std::sync::OnceLock::new();
    let Ok(mtime) = std::fs::metadata(&full).and_then(|m| m.modified()) else { return Err(ApiError::not_found("no such audio file")) };
    let cache = CACHE.get_or_init(Default::default);
    if let Some((t, v)) = cache.lock().unwrap().get(&full) {
        if *t == mtime {
            return Ok(v.clone());
        }
    }
    let path = full.clone();
    let computed = tokio::task::spawn_blocking(move || {
        let (frames, sr) = crate::wav::read(&path).map_err(|e| e.to_string())?;
        let bins = 2000.min(frames.len().max(1));
        let per = frames.len() as f64 / bins as f64;
        let peaks: Vec<f64> = (0..bins)
            .map(|b| {
                let a = (b as f64 * per) as usize;
                let z = (((b + 1) as f64 * per) as usize).min(frames.len()).max(a + 1).min(frames.len());
                let pk = frames[a.min(frames.len())..z].iter().fold(0.0f64, |m, f| m.max(f[0].abs()).max(f[1].abs()));
                (pk.min(1.0) * 1000.0).round() / 1000.0
            })
            .collect();
        Ok::<Peaks, String>(Peaks { seconds: frames.len() as f64 / sr.max(1) as f64, peaks })
    })
    .await
    .map_err(ie)?
    .map_err(ApiError::bad_request)?;
    cache.lock().unwrap().insert(full, (mtime, computed.clone()));
    Ok(computed)
}

fn tool_result(o: tools::ToolOut) -> ToolResult {
    ToolResult { text: o.text, data: o.json, image_png_base64: o.image.map(|i| base64::engine::general_purpose::STANDARD.encode(i)) }
}

async fn run_tool(app: Arc<App>, name: String, args: Value, actor: String) -> Result<ToolResult, ApiError> {
    match tokio::task::spawn_blocking(move || tools::call(&app, &name, &args, &actor)).await {
        Ok(Ok(o)) => Ok(tool_result(o)),
        Ok(Err(e)) => Err(ApiError::bad_request(e)),
        Err(e) => Err(ApiError::internal(format!("tool crashed: {e}"))),
    }
}

fn without_actor(mut o: JsonObject) -> (Value, Option<String>) {
    let actor = o.remove("actor").and_then(|v| v.as_str().map(|s| s.to_string()));
    (Value::Object(o), actor)
}

fn as_object(v: Value) -> JsonObject {
    match v {
        Value::Object(o) => o,
        other => {
            let mut o = JsonObject::new();
            o.insert("value".into(), other);
            o
        }
    }
}

/// 128 random bits as hex: a comment's reaction key.
fn random_key() -> String {
    db::random_bytes(16).iter().map(|b| format!("{b:02x}")).collect()
}

/// How many comments are kept, in memory and in the project's `.comments.json`: the latest ones.
const COMMENTS_KEPT: usize = 200;
const REACTIONS: [&str; 2] = ["eyes", "cleared"];

/// A comment as clients see it: the reaction key is for the webhook's receiver only.
fn without_key(c: &Value) -> Value {
    let mut c = c.clone();
    if let Some(o) = c.as_object_mut() {
        o.remove("key");
    }
    c
}

fn deliver(url: &str, payload: &Value) -> Result<u16, String> {
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let sent = agent.post(url).set("Content-Type", "application/json").set("User-Agent", concat!("web-daw/", env!("CARGO_PKG_VERSION"))).send_string(&payload.to_string());
    match sent {
        Ok(r) => Ok(r.status()),
        Err(ureq::Error::Status(code, r)) => {
            let said: String = r.into_string().unwrap_or_default().trim().chars().take(200).collect();
            Err(format!("the webhook refused the comment: HTTP {code}{}", if said.is_empty() { String::new() } else { format!(" ({said})") }))
        }
        Err(e) => Err(format!("the webhook could not be reached: {e}")),
    }
}

/// React to a comment. With `key` (the webhook receiver), an unknown comment and a wrong key
/// look the same.
fn react(app: &Arc<App>, id: &str, reaction: &str, key: Option<&str>, actor: &str) -> Result<JsonObject, ApiError> {
    let time = db::now();
    let comment = {
        let mut list = app.comments.lock().unwrap();
        let found = list.iter_mut().find(|c| c["id"] == id);
        if let Some(k) = key {
            if !found.as_ref().is_some_and(|c| auth::same_secret(k, c["key"].as_str().unwrap_or(""))) {
                return Err(ApiError::forbidden("unknown comment or wrong key: both come from the webhook payload's \"reaction\""));
            }
        }
        let Some(c) = found else {
            return Err(ApiError::not_found(format!("no comment \"{id}\": ids come from the webhook payload, and only the project's latest {COMMENTS_KEPT} comments can be reacted to")));
        };
        if !REACTIONS.contains(&reaction) {
            return Err(ApiError::bad_request(format!("\"reaction\" must be one of: {}", REACTIONS.join(", "))));
        }
        c["reaction"] = json!({"reaction": reaction, "by": actor, "time": time});
        without_key(c)
    };
    app.save_comments();
    app.emit(json!({"type": "reaction", "comment": comment}));
    Ok(as_object(comment))
}

// ------------------------------------------------------------------- router

/// The whole server: the API, the WebSocket and MCP, and the web UI with its single-page
/// fallback (any other GET returns `index.html`, so links into the app work).
pub fn router(server: Arc<Server>) -> Router {
    let web = server.cfg.web.clone();
    let files = ServeDir::new(&web).fallback(ServeFile::new(web.join("index.html")));
    gen::router(server)
        .fallback(move |request: Request| {
            let files = files.clone();
            async move {
                // a mistyped API address is an API error, not the app's page
                let path = request.uri().path();
                if ["/api/", "/auth/", "/hooks/", "/mcp/"].iter().any(|p| path.starts_with(p)) || path == "/mcp" {
                    return ApiError::not_found("no such endpoint: see /openapi.json").into_response();
                }
                match files.oneshot(request).await {
                    Ok(r) => r.into_response(),
                    Err(e) => ie(e).into_response(),
                }
            }
        })
        .layer(middleware::from_fn(|request: Request, next: middleware::Next| async move {
            let policy = cache_policy(request.uri().path());
            let mut res = next.run(request).await;
            let html = res.headers().get(header::CONTENT_TYPE).is_some_and(|t| t.as_bytes().starts_with(b"text/html"));
            let policy = match policy {
                // the app's page standing in for a missing asset must not be kept under its name
                CachePolicy::Immutable if html || !res.status().is_success() => CachePolicy::Revalidate,
                p => p,
            };
            res.headers_mut().entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static(policy.header()));
            res
        }))
        .layer(DefaultBodyLimit::max(1024 * 1024 * 1024))
}

/// How long a response may be kept, by browsers and by shared caches such as a CDN in front of
/// the server (Cloudflare and the like follow Cache-Control). A handler's own header wins.
#[derive(Clone, Copy, Debug, PartialEq)]
enum CachePolicy {
    /// The UI's built files: their names carry a hash of their content, so they never change.
    Immutable,
    /// Anything about a person or a project: never kept by a shared cache.
    Private,
    /// The app's page and its other files: kept, but checked again on every use. Without this a
    /// browser keeps using a file after it changes (files with only Last-Modified are cached
    /// heuristically, and a reload does not re-check them).
    Revalidate,
}

impl CachePolicy {
    fn header(self) -> &'static str {
        match self {
            CachePolicy::Immutable => "public, max-age=31536000, immutable",
            CachePolicy::Private => "private, no-cache",
            CachePolicy::Revalidate => "no-cache",
        }
    }
}

fn cache_policy(path: &str) -> CachePolicy {
    if path.starts_with("/assets/") {
        CachePolicy::Immutable
    } else if ["/api/", "/auth/", "/hooks/", "/mcp/"].iter().any(|p| path.starts_with(p)) || path == "/mcp" {
        CachePolicy::Private
    } else {
        CachePolicy::Revalidate
    }
}

// ---------------------------------------------------------------------- api

impl Api for Server {
    type Principal = Who;

    async fn authenticate(&self, req: &Req, schemes: &[Scheme]) -> Result<Who, ApiError> {
        if schemes.contains(&Scheme::Session) {
            if let Some(t) = auth::cookie(&req.headers, SESSION_COOKIE) {
                if let Some(u) = self.db.session_user(&t).map_err(ie)? {
                    return Ok(Who::User(u));
                }
            }
        }
        if schemes.contains(&Scheme::Admin) {
            let Some(expected) = self.cfg.admin_token.as_deref() else {
                return Err(ApiError::unauthorized("the admin API is off: start the server with an admin token ($DAW_ADMIN_TOKEN or $DAW_ADMIN_TOKEN_FILE)"));
            };
            if bearer(&req.headers).is_some_and(|t| auth::same_secret(t.trim(), expected.trim())) {
                return Ok(Who::Admin);
            }
            return Err(ApiError::unauthorized("send the server's admin token: \"Authorization: Bearer <token>\""));
        }
        if schemes.contains(&Scheme::Agent) {
            let given = bearer(&req.headers).or_else(|| query_param(&req.uri, "token"));
            if let (Some(t), Some(pid)) = (given, req.path.get("pid")) {
                if self.hub.agent_token(pid).is_some_and(|expected| auth::same_secret(&t, &expected)) {
                    return Ok(Who::Agent(pid.clone()));
                }
            }
        }
        Err(ApiError::unauthorized(if schemes.contains(&Scheme::Agent) {
            "sign in, or send the project's agent token: \"Authorization: Bearer <token>\" or ?token=<token> (Agents tab)"
        } else {
            "sign in first"
        }))
    }

    // -------------------------------------------------------------- auth

    async fn auth_config(&self, _req: Req) -> Result<AuthConfig, ApiError> {
        Ok(AuthConfig { google: self.cfg.oauth.is_some() })
    }

    async fn google_login(&self, params: GoogleLoginParams, _request: Request) -> Response {
        let Some(provider) = &self.cfg.oauth else {
            return ApiError::not_found("signing in is not configured on this server: start it with GOOGLE_CLIENT_ID and GOOGLE_CLIENT_SECRET").into_response();
        };
        let state = db::new_secret();
        let next = auth::safe_next(params.next.as_deref().unwrap_or("/"));
        let cookie = auth::set_cookie(OAUTH_COOKIE, &auth::encode(&format!("{state}|{next}")), 600, "/auth", self.secure());
        redirect(&provider.consent_url(&self.redirect_uri(), &state), &[cookie])
    }

    async fn google_callback(&self, params: GoogleCallbackParams, request: Request) -> Response {
        let clear = auth::set_cookie(OAUTH_COOKIE, "", 0, "/auth", self.secure());
        let fail = |why: &str| redirect(&format!("/?auth_error={}", auth::encode(why)), std::slice::from_ref(&clear));
        let Some(provider) = self.cfg.oauth.clone() else { return fail("signing in is not configured on this server") };
        if let Some(e) = params.error.filter(|e| !e.is_empty()) {
            return fail(&if e == "access_denied" { "Signing in with Google was cancelled".to_string() } else { format!("Google refused the sign-in: {e}") });
        }
        let saved = auth::cookie(request.headers(), OAUTH_COOKIE).map(|c| auth::decode(&c)).unwrap_or_default();
        let (state, next) = saved.split_once('|').unwrap_or(("", "/"));
        let (Some(code), Some(given)) = (params.code.filter(|c| !c.is_empty()), params.state) else { return fail("Google sent the browser back without a sign-in code") };
        if !auth::same_secret(&given, state) {
            return fail("This sign-in link has expired or was opened in another browser. Please sign in again.");
        }
        let redirect_uri = self.redirect_uri();
        let profile = match tokio::task::spawn_blocking(move || provider.profile(&code, &redirect_uri)).await {
            Ok(Ok(p)) => p,
            Ok(Err(e)) => return fail(&e),
            Err(e) => return fail(&e.to_string()),
        };
        if !profile.email_verified {
            return fail("Google has not verified this account's email address");
        }
        let Some(email) = db::normalize_email(&profile.email) else { return fail("Google gave an email address that is not valid") };
        let name = profile.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| email.split('@').next().unwrap_or("").to_string());
        let user = match self.db.sign_in_google(&profile.sub, &email, &name, profile.picture.as_deref()) {
            Ok(u) => u,
            Err(e) => return fail(&e.to_string()),
        };
        match self.db.is_banned(&user.id) {
            Ok(false) => {}
            Ok(true) => return fail("This account has been suspended."),
            Err(e) => return fail(&e.to_string()),
        }
        match self.db.new_session(&user.id) {
            Ok(token) => redirect(&auth::safe_next(next), &[clear.clone(), auth::set_cookie(SESSION_COOKIE, &token, auth::SESSION_COOKIE_MAX_AGE, "/", self.secure())]),
            Err(e) => fail(&e.to_string()),
        }
    }

    async fn logout(&self, request: Request) -> Response {
        if let Some(t) = auth::cookie(request.headers(), SESSION_COOKIE) {
            let _ = self.db.end_session(&t);
        }
        let mut r = StatusCode::NO_CONTENT.into_response();
        if let Ok(v) = HeaderValue::from_str(&auth::set_cookie(SESSION_COOKIE, "", 0, "/", self.secure())) {
            r.headers_mut().append(header::SET_COOKIE, v);
        }
        r
    }

    async fn me(&self, who: Who, _req: Req) -> Result<gen::User, ApiError> {
        Ok(user_out(self.user(&who)?))
    }

    // ---------------------------------------------------------- projects

    async fn list_projects(&self, who: Who, _req: Req) -> Result<Vec<ProjectInfo>, ApiError> {
        let u = self.user(&who)?;
        let mut list: Vec<ProjectInfo> = self.db.projects_of(&u.id).map_err(ie)?.iter().map(|r| self.project_info(r)).collect();
        list.sort_by(|a, b| b.updated.cmp(&a.updated).then_with(|| a.name.cmp(&b.name)));
        Ok(list)
    }

    async fn create_project(&self, who: Who, _req: Req, body: NewProject) -> Result<ProjectInfo, ApiError> {
        let u = self.user(&who)?;
        let name = body.name.trim();
        if name.is_empty() || name.chars().count() > 120 {
            return Err(ApiError::bad_request("a project needs a name of 1 to 120 characters"));
        }
        let id = db::new_id(10);
        let dir = self.hub.dir(&id);
        std::fs::create_dir_all(&dir).map_err(ie)?;
        let song = crate::model::Project::new(name);
        std::fs::write(dir.join("project.json"), serde_json::to_string_pretty(&song).map_err(ie)?).map_err(ie)?;
        self.hub.new_agent_token(&id).map_err(ie)?;
        self.db.create_project(&id, name, &u.id).map_err(ie)?;
        let row = self.db.project_for(&id, &u.id).map_err(ie)?.ok_or_else(|| ApiError::internal("the new project vanished"))?;
        Ok(self.project_info(&row))
    }

    async fn get_project_info(&self, who: Who, req: Req, params: GetProjectInfoParams) -> Result<ProjectInfo, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        Ok(self.project_info(&a.row))
    }

    async fn update_project(&self, who: Who, req: Req, params: UpdateProjectParams, body: ProjectPatch) -> Result<ProjectInfo, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        self.owner_only(&a, "rename the project")?;
        if let Some(name) = body.name.as_deref().map(str::trim) {
            if name.is_empty() || name.chars().count() > 120 {
                return Err(ApiError::bad_request("a project needs a name of 1 to 120 characters"));
            }
            self.db.rename_project(&params.pid, name).map_err(ie)?;
            // the song carries its name too (renders, the webhook payload, agents' summaries)
            let app = self.app(&params.pid)?;
            if app.project().name != name {
                app.apply(&[json!({"cmd": "set_project", "name": name})], &a.actor, "Rename the project", false, None).map_err(|e| ApiError::bad_request(e.message))?;
            }
        }
        let row = self.db.project_for(&params.pid, &a.user.as_ref().map(|u| u.id.clone()).unwrap_or_default()).map_err(ie)?.ok_or_else(|| ApiError::internal("project vanished"))?;
        Ok(self.project_info(&row))
    }

    async fn delete_project(&self, who: Who, req: Req, params: DeleteProjectParams) -> Result<(), ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        self.owner_only(&a, "delete the project")?;
        self.hub.close(&params.pid);
        self.db.delete_project(&params.pid).map_err(ie)?;
        match std::fs::remove_dir_all(self.hub.dir(&params.pid)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(ie(e)),
            _ => Ok(()),
        }
    }

    // ----------------------------------------------------------- members

    async fn list_members(&self, who: Who, req: Req, params: ListMembersParams) -> Result<Vec<Member>, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        Ok(self.db.members(&params.pid).map_err(ie)?.iter().map(member_out).collect())
    }

    async fn add_member(&self, who: Who, req: Req, params: AddMemberParams, body: NewMember) -> Result<Member, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        self.owner_only(&a, "add contributors")?;
        let Some(email) = db::normalize_email(&body.email) else { return Err(ApiError::bad_request(format!("\"{}\" is not an email address", body.email.trim()))) };
        let role = body.role.unwrap_or(Role::Editor);
        if role == Role::Owner {
            return Err(ApiError::bad_request("add them as an editor, then make them owner to hand the project over"));
        }
        if self.db.members(&params.pid).map_err(ie)?.iter().any(|m| m.email == email) {
            return Err(ApiError::conflict(format!("{email} is already on this project")));
        }
        let id = match self.db.user_by_email(&email).map_err(ie)? {
            Some(u) => {
                self.db.add_member(&params.pid, &u.id, role.as_str()).map_err(ie)?;
                u.id
            }
            None => self.db.add_invite(&params.pid, &email, role.as_str()).map_err(ie)?,
        };
        let m = self.db.member(&params.pid, &id).map_err(ie)?.ok_or_else(|| ApiError::internal("member vanished"))?;
        Ok(member_out(&m))
    }

    async fn update_member(&self, who: Who, req: Req, params: UpdateMemberParams, body: MemberPatch) -> Result<Member, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        self.owner_only(&a, "change contributors' roles")?;
        let target = self.db.member(&params.pid, &params.mid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no contributor \"{}\" on this project", params.mid)))?;
        match (body.role, target.role.as_str()) {
            (Role::Owner, "owner") | (Role::Editor, "editor") => {}
            (Role::Owner, _) if target.pending => return Err(ApiError::bad_request(format!("{} has not signed in yet: the project can be handed over once they have", target.email))),
            (Role::Owner, _) => self.db.transfer(&params.pid, &a.row.owner.id, &target.id).map_err(ie)?,
            (Role::Editor, _) => return Err(ApiError::bad_request("the owner stays owner until they hand the project to someone else (make another contributor owner)")),
        }
        let m = self.db.member(&params.pid, &params.mid).map_err(ie)?.ok_or_else(|| ApiError::internal("member vanished"))?;
        Ok(member_out(&m))
    }

    async fn remove_member(&self, who: Who, req: Req, params: RemoveMemberParams) -> Result<(), ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        let me = a.user.as_ref().map(|u| u.id.as_str()).unwrap_or("");
        if params.mid == me {
            if a.owner {
                return Err(ApiError::bad_request("the owner cannot leave: hand the project to someone else first, or delete it"));
            }
            return self.db.remove_member(&params.pid, me).map_err(ie);
        }
        self.owner_only(&a, "remove contributors")?;
        let target = self.db.member(&params.pid, &params.mid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no contributor \"{}\" on this project", params.mid)))?;
        self.db.remove_member(&params.pid, &target.id).map_err(ie)
    }

    async fn get_agent_token(&self, who: Who, req: Req, params: GetAgentTokenParams) -> Result<AgentToken, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let token = match self.hub.agent_token(&params.pid) {
            Some(t) => t,
            None => self.hub.new_agent_token(&params.pid).map_err(ie)?,
        };
        Ok(AgentToken { token })
    }

    async fn rotate_agent_token(&self, who: Who, req: Req, params: RotateAgentTokenParams) -> Result<AgentToken, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, None)?;
        self.owner_only(&a, "replace the agent token")?;
        let token = self.hub.new_agent_token(&params.pid).map_err(ie)?;
        let _ = self.kicks.send(Kick::Agents(params.pid.clone()));
        Ok(AgentToken { token })
    }

    async fn use_sample(&self, who: Who, req: Req, params: UseSampleParams, body: SampleUse) -> Result<FilePath, ApiError> {
        let u = self.user(&who)?.clone();
        self.access(&who, &params.pid, &req.headers, None)?;
        let s = self.db.sample(&u.id, &body.sample_id).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no sample \"{}\" in your library", body.sample_id)))?;
        let dir = self.hub.dir(&params.pid).join("samples");
        std::fs::create_dir_all(&dir).map_err(ie)?;
        let stem = clean_file_name(&s.name);
        let stem = if stem.is_empty() { "sample".to_string() } else { stem };
        let mut name = format!("{stem}.wav");
        let mut n = 2;
        while dir.join(&name).exists() {
            name = format!("{stem}-{n}.wav");
            n += 1;
        }
        std::fs::copy(self.sample_file(&u.id, &s.id), dir.join(&name)).map_err(ie)?;
        Ok(FilePath { path: format!("samples/{name}") })
    }

    // ----------------------------------------------------------- samples

    async fn list_samples(&self, who: Who, _req: Req) -> Result<Vec<Sample>, ApiError> {
        let u = self.user(&who)?;
        Ok(self.db.samples(&u.id).map_err(ie)?.iter().map(sample_out).collect())
    }

    async fn upload_sample(&self, who: Who, _req: Req, params: UploadSampleParams, body: Bytes) -> Result<Sample, ApiError> {
        let u = self.user(&who)?;
        if body.len() > LIBRARY_MAX_BYTES {
            return Err(ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, format!("a sample can be at most {} MB", LIBRARY_MAX_BYTES / 1024 / 1024)));
        }
        let base = params.name.rsplit(['/', '\\']).next().unwrap_or("").trim();
        let name: String = base.strip_suffix(".wav").or_else(|| base.strip_suffix(".WAV")).unwrap_or(base).chars().filter(|c| !c.is_control()).take(120).collect();
        let name = if name.trim().is_empty() { "sample".to_string() } else { name.trim().to_string() };
        let data = body.clone();
        let parsed = tokio::task::spawn_blocking(move || crate::wav::parse(&data).map(|(f, sr)| (f.len(), sr))).await.map_err(ie)?;
        let (frames, sr) = parsed.map_err(|e| ApiError::bad_request(format!("{} is not a readable WAV file: {e}", params.name.trim())))?;
        let row = db::SampleRow {
            id: db::new_id(12),
            user_id: u.id.clone(),
            name,
            seconds: frames as f64 / sr.max(1) as f64,
            channels: wav_channels(&body),
            sample_rate: sr as i64,
            bytes: body.len() as i64,
            created: db::now(),
        };
        let file = self.sample_file(&u.id, &row.id);
        std::fs::create_dir_all(file.parent().expect("sample dir")).map_err(ie)?;
        std::fs::write(&file, &body).map_err(ie)?;
        self.db.add_sample(&row, &format!("{}.wav", row.id)).map_err(ie)?;
        Ok(sample_out(&row))
    }

    async fn rename_sample(&self, who: Who, _req: Req, params: RenameSampleParams, body: SamplePatch) -> Result<Sample, ApiError> {
        let u = self.user(&who)?;
        let name: String = body.name.trim().chars().filter(|c| !c.is_control()).take(120).collect();
        if name.is_empty() {
            return Err(ApiError::bad_request("a sample needs a name"));
        }
        let mut s = self.db.sample(&u.id, &params.sid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no sample \"{}\" in your library", params.sid)))?;
        self.db.rename_sample(&s.id, &name).map_err(ie)?;
        s.name = name;
        Ok(sample_out(&s))
    }

    async fn delete_sample(&self, who: Who, _req: Req, params: DeleteSampleParams) -> Result<(), ApiError> {
        let u = self.user(&who)?;
        let s = self.db.sample(&u.id, &params.sid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no sample \"{}\" in your library", params.sid)))?;
        self.db.delete_sample(&s.id).map_err(ie)?;
        let _ = std::fs::remove_file(self.sample_file(&u.id, &s.id));
        Ok(())
    }

    async fn sample_audio(&self, who: Who, params: SampleAudioParams, _request: Request) -> Response {
        let u = match self.user(&who) {
            Ok(u) => u,
            Err(e) => return e.into_response(),
        };
        match self.db.sample(&u.id, &params.sid) {
            Ok(Some(s)) => match tokio::fs::read(self.sample_file(&u.id, &s.id)).await {
                Ok(bytes) => ([(header::CONTENT_TYPE, "audio/wav"), (header::CACHE_CONTROL, "private, max-age=3600")], bytes).into_response(),
                Err(e) => ie(e).into_response(),
            },
            Ok(None) => ApiError::not_found(format!("no sample \"{}\" in your library", params.sid)).into_response(),
            Err(e) => ie(e).into_response(),
        }
    }

    async fn sample_peaks(&self, who: Who, _req: Req, params: SamplePeaksParams) -> Result<Peaks, ApiError> {
        let u = self.user(&who)?;
        let s = self.db.sample(&u.id, &params.sid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no sample \"{}\" in your library", params.sid)))?;
        peaks_of(self.sample_file(&u.id, &s.id)).await
    }

    // -------------------------------------------------------------- song

    async fn get_state(&self, who: Who, req: Req, params: GetStateParams) -> Result<ProjectState, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let app = self.app(&params.pid)?;
        let store = app.store.lock().unwrap();
        let t = app.transport.lock().unwrap().clone();
        Ok(ProjectState {
            project: as_object(serde_json::to_value(&*store.project).map_err(ie)?),
            can_undo: store.can_undo(),
            can_redo: store.can_redo(),
            transport: Transport { playing: t.playing, tick: t.tick, loop_range: t.loop_range.map(|(a, b)| vec![a, b]) },
        })
    }

    async fn get_summary(&self, who: Who, params: GetSummaryParams, request: Request) -> Response {
        if let Err(e) = self.access(&who, &params.pid, request.headers(), None) {
            return e.into_response();
        }
        match self.app(&params.pid) {
            Ok(app) => text(summary::project_summary(&app.project())),
            Err(e) => e.into_response(),
        }
    }

    async fn read_item(&self, who: Who, params: ReadItemParams, request: Request) -> Response {
        if let Err(e) = self.access(&who, &params.pid, request.headers(), None) {
            return e.into_response();
        }
        let app = match self.app(&params.pid) {
            Ok(a) => a,
            Err(e) => return e.into_response(),
        };
        match tools::call(&app, "read", &json!({"id": params.id.unwrap_or_default()}), "reader") {
            Ok(o) => text(o.text),
            Err(e) => ApiError::bad_request(e).into_response(),
        }
    }

    async fn get_history(&self, who: Who, req: Req, params: GetHistoryParams) -> Result<History, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let app = self.app(&params.pid)?;
        let store = app.store.lock().unwrap();
        let history: Vec<HistoryEntry> = serde_json::from_value(serde_json::to_value(&store.history).map_err(ie)?).map_err(ie)?;
        Ok(History { history, can_undo: store.can_undo(), can_redo: store.can_redo() })
    }

    async fn apply_commands(&self, who: Who, req: Req, params: ApplyCommandsParams, body: Commands) -> Result<CommandResults, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.actor.as_deref())?;
        let app = self.app(&params.pid)?;
        let commands: Vec<Value> = body.commands.into_iter().map(Value::Object).collect();
        let exp = body.expected_revision.and_then(|r| u64::try_from(r).ok());
        let r = app.apply(&commands, &a.actor, body.label.as_deref().unwrap_or(""), body.dry_run.unwrap_or(false), exp).map_err(|e| ApiError::bad_request(e.message))?;
        serde_json::from_value(r).map_err(ie)
    }

    async fn undo(&self, who: Who, req: Req, params: UndoParams, body: Option<UndoRequest>) -> Result<ToolResult, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.as_ref().and_then(|b| b.actor.as_deref()))?;
        let app = self.app(&params.pid)?;
        let v = app.undo(&a.actor, body.and_then(|b| b.all).unwrap_or(false)).map_err(ApiError::bad_request)?;
        Ok(ToolResult { text: format!("undid \"{}\"", v["undone"].as_str().unwrap_or("")), data: Some(v), image_png_base64: None })
    }

    async fn redo(&self, who: Who, req: Req, params: RedoParams, body: Option<UndoRequest>) -> Result<ToolResult, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.as_ref().and_then(|b| b.actor.as_deref()))?;
        let app = self.app(&params.pid)?;
        let v = app.redo(&a.actor).map_err(ApiError::bad_request)?;
        Ok(ToolResult { text: format!("redid \"{}\"", v["redone"].as_str().unwrap_or("")), data: Some(v), image_png_base64: None })
    }

    async fn transport(&self, who: Who, req: Req, params: TransportParams, body: TransportRequest) -> Result<ToolResult, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.actor.as_deref())?;
        let app = self.app(&params.pid)?;
        if body.action == TransportRequestAction::Panic {
            app.send(Ctl::Panic);
            return Ok(ToolResult { text: "all sound stopped".into(), data: None, image_png_base64: None });
        }
        let (args, _) = without_actor(as_object(serde_json::to_value(&body).map_err(ie)?));
        run_tool(app, "transport".into(), args, a.actor).await
    }

    async fn play_note(&self, who: Who, req: Req, params: PlayNoteParams, body: NoteRequest) -> Result<ToolResult, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let app = self.app(&params.pid)?;
        if !(0..=127).contains(&body.pitch) {
            return Err(ApiError::bad_request("\"pitch\" is a MIDI note number, 0 to 127 (60 is middle C)"));
        }
        let vel = body.velocity.unwrap_or(100).clamp(1, 127) as u8;
        app.send(Ctl::Note { track: body.track, pitch: body.pitch as u8, vel, on: body.on.unwrap_or(true) });
        Ok(ToolResult { text: String::new(), data: None, image_png_base64: None })
    }

    async fn render(&self, who: Who, req: Req, params: RenderParams, body: Option<JsonObject>) -> Result<ToolResult, ApiError> {
        let (args, actor) = without_actor(body.unwrap_or_default());
        let a = self.access(&who, &params.pid, &req.headers, actor.as_deref())?;
        run_tool(self.app(&params.pid)?, "render".into(), args, a.actor).await
    }

    async fn analyze(&self, who: Who, req: Req, params: AnalyzeParams, body: Option<JsonObject>) -> Result<ToolResult, ApiError> {
        let (args, actor) = without_actor(body.unwrap_or_default());
        let a = self.access(&who, &params.pid, &req.headers, actor.as_deref())?;
        run_tool(self.app(&params.pid)?, "analyze".into(), args, a.actor).await
    }

    async fn run_tool(&self, who: Who, req: Req, params: RunToolParams, body: Option<JsonObject>) -> Result<ToolResult, ApiError> {
        let (args, actor) = without_actor(body.unwrap_or_default());
        let a = self.access(&who, &params.pid, &req.headers, actor.as_deref())?;
        run_tool(self.app(&params.pid)?, params.name, args, a.actor).await
    }

    async fn get_image(&self, who: Who, params: GetImageParams, request: Request) -> Response {
        if let Err(e) = self.access(&who, &params.pid, request.headers(), None) {
            return e.into_response();
        }
        let app = match self.app(&params.pid) {
            Ok(a) => a,
            Err(e) => return e.into_response(),
        };
        let kind = params.kind.unwrap_or_else(|| "arrangement".into());
        let mut args = serde_json::Map::new();
        for k in ["from", "to", "clip"] {
            if let Some(v) = query_param(request.uri(), k) {
                args.insert(k.to_string(), json!(v));
            }
        }
        let name = match kind.as_str() {
            "arrangement" | "clip" => "screenshot",
            "spectrogram" | "waveform" => {
                args.insert("image".into(), json!(kind));
                "analyze"
            }
            _ => return ApiError::bad_request("kind must be arrangement, clip, spectrogram or waveform").into_response(),
        };
        match tokio::task::spawn_blocking(move || tools::call(&app, name, &Value::Object(args), "viewer")).await {
            Ok(Ok(o)) => match o.image {
                Some(png) => ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
                None => ApiError::bad_request("no image produced").into_response(),
            },
            Ok(Err(e)) => ApiError::bad_request(e).into_response(),
            Err(e) => ie(e).into_response(),
        }
    }

    async fn upload_audio(&self, who: Who, req: Req, params: UploadAudioParams, body: Bytes) -> Result<FilePath, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let app = self.app(&params.pid)?;
        let clean = clean_file_name(&params.name);
        if !clean.to_ascii_lowercase().ends_with(".wav") {
            return Err(ApiError::bad_request("only .wav files can be uploaded; convert other formats to WAV first"));
        }
        if let Err(e) = crate::wav::parse(&body) {
            return Err(ApiError::bad_request(format!("{clean} is not a readable WAV: {e}")));
        }
        let dir = app.dir.join("audio");
        std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join(&clean), &body)).map_err(ie)?;
        Ok(FilePath { path: format!("audio/{clean}") })
    }

    async fn get_peaks(&self, who: Who, req: Req, params: GetPeaksParams) -> Result<Peaks, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let rel = safe_path(&params.path).map_err(|_| ApiError::bad_request("peaks needs ?path=<wav inside the project>"))?;
        peaks_of(self.hub.dir(&params.pid).join(rel)).await
    }

    async fn get_render_file(&self, who: Who, params: GetRenderFileParams, request: Request) -> Response {
        if let Err(e) = self.access(&who, &params.pid, request.headers(), None) {
            return e.into_response();
        }
        let Ok(rel) = safe_path(&params.file) else { return ApiError::not_found("no such render").into_response() };
        let full = self.hub.dir(&params.pid).join("renders").join(&rel);
        match tokio::fs::read(&full).await {
            Ok(bytes) => {
                let ct = match rel.rsplit('.').next() {
                    Some("wav") => "audio/wav",
                    Some("mp3") => "audio/mpeg",
                    Some("flac") => "audio/flac",
                    _ => "application/octet-stream",
                };
                ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-store")], bytes).into_response()
            }
            Err(_) => ApiError::not_found(format!("no render \"{rel}\"")).into_response(),
        }
    }

    async fn get_webhook(&self, who: Who, req: Req, params: GetWebhookParams) -> Result<Webhook, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        Ok(Webhook { url: self.app(&params.pid)?.webhook.lock().unwrap().clone() })
    }

    async fn set_webhook(&self, who: Who, req: Req, params: SetWebhookParams, body: WebhookSet) -> Result<Webhook, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let url = self.app(&params.pid)?.set_webhook(&body.url).map_err(ApiError::bad_request)?;
        Ok(Webhook { url })
    }

    async fn list_comments(&self, who: Who, req: Req, params: ListCommentsParams) -> Result<CommentList, ApiError> {
        self.access(&who, &params.pid, &req.headers, None)?;
        let app = self.app(&params.pid)?;
        let comments = app.comments.lock().unwrap().iter().map(|c| as_object(without_key(c))).collect();
        Ok(CommentList { comments })
    }

    /// The comment is posted to the project's webhook as {"event": "comment", "id", "text",
    /// "author", "time", "project", "target", "context", "source", "reaction": {url, key}}, and
    /// this request succeeds only if the webhook accepted it. A delivered comment is kept beside
    /// the project (`.comments.json`) and open clients are told of it.
    async fn post_comment(&self, who: Who, req: Req, params: PostCommentParams, body: NewComment) -> Result<JsonObject, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.actor.as_deref())?;
        let app = self.app(&params.pid)?;
        let text = body.text.trim().to_string();
        if text.is_empty() {
            return Err(ApiError::bad_request("a comment needs \"text\""));
        }
        if text.chars().count() > 4000 {
            return Err(ApiError::bad_request("a comment can be at most 4000 characters"));
        }
        let target = body.target.map(Value::Object).unwrap_or(Value::Null);
        let context = body.context.map(Value::Object).unwrap_or(Value::Null);
        if target.to_string().len() + context.to_string().len() > 64 * 1024 {
            return Err(ApiError::bad_request("the comment's target and context are too large (64 kB at most)"));
        }
        let Some(url) = app.webhook.lock().unwrap().clone() else {
            return Err(ApiError::bad_request(format!("no webhook address is configured, so the comment has nowhere to go. Set one with POST {}/webhook {{\"url\": \"https://…\"}}.", app.base)));
        };
        let project = app.project();
        let meta = json!({"id": app.id, "name": project.name, "revision": project.revision});
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        // unique across restarts too, so a late reaction cannot land on another comment
        let id = format!("c{:x}-{}", now.as_millis(), NEXT.fetch_add(1, Ordering::Relaxed));
        // The receiver reacts with this address and key, so it never needs other credentials.
        let key = random_key();
        let payload = json!({
            "event": "comment",
            "id": id,
            "reaction": {"url": format!("{}/{id}/reaction", app.hooks_url), "key": key},
            "text": text,
            "author": a.actor,
            "time": now.as_secs(),
            "project": meta,
            "target": target,
            "context": context,
            "source": body.source.map(|s| s.chars().take(200).collect::<String>()),
        });
        // remembered before it is sent: the receiver may react while it is still answering the webhook
        {
            let mut list = app.comments.lock().unwrap();
            if list.len() >= COMMENTS_KEPT {
                list.remove(0);
            }
            list.push(json!({"id": id, "text": text, "author": a.actor, "time": now.as_secs(), "revision": project.revision, "target": target, "context": context, "reaction": null, "key": key}));
        }
        let sent = tokio::task::spawn_blocking(move || deliver(&url, &payload)).await;
        if matches!(sent, Ok(Ok(_))) {
            let comment = app.comments.lock().unwrap().iter().find(|c| c["id"] == id.as_str()).map(without_key);
            if let Some(c) = comment {
                app.emit(json!({"type": "comment", "comment": c}));
            }
        } else {
            app.comments.lock().unwrap().retain(|c| c["id"] != id.as_str());
        }
        // also after a failure: a reaction that came in meanwhile may have saved the comment
        app.save_comments();
        match sent {
            Ok(Ok(status)) => Ok(as_object(json!({"delivered": true, "status": status, "id": id}))),
            Ok(Err(e)) => Err(ApiError::new(StatusCode::BAD_GATEWAY, e)),
            Err(e) => Err(ie(e)),
        }
    }

    async fn react(&self, who: Who, req: Req, params: ReactParams, body: ReactionRequest) -> Result<JsonObject, ApiError> {
        let a = self.access(&who, &params.pid, &req.headers, body.actor.as_deref())?;
        react(&self.app(&params.pid)?, &params.cid, body.reaction.as_str(), None, &a.actor)
    }

    async fn react_with_key(&self, req: Req, params: ReactWithKeyParams, body: ReactionRequest) -> Result<JsonObject, ApiError> {
        let refused = || ApiError::forbidden("unknown comment or wrong key: both come from the webhook payload's \"reaction\"");
        if self.db.project_by_id(&params.pid).map_err(ie)?.is_none() {
            return Err(refused());
        }
        let app = self.app(&params.pid)?;
        let actor = actor_of(&req.headers, body.actor.as_deref(), "agent");
        react(&app, &params.cid, body.reaction.as_str(), Some(body.key.as_deref().unwrap_or("")), &actor)
    }

    async fn socket(&self, who: Who, params: SocketParams, request: Request) -> Response {
        if let Err(e) = self.access(&who, &params.pid, request.headers(), None) {
            return e.into_response();
        }
        let app = match self.app(&params.pid) {
            Ok(a) => a,
            Err(e) => return e.into_response(),
        };
        let kicks = self.kicks.subscribe();
        match WebSocketUpgrade::from_request(request, &()).await {
            Ok(ws) => ws.on_upgrade(move |socket| ws_session(app, socket, who, kicks)),
            Err(e) => e.into_response(),
        }
    }

    async fn mcp(&self, who: Who, params: McpParams, request: Request) -> Response {
        let headers = request.headers().clone();
        // Browsers send an Origin header; the MCP endpoint does not accept cross-site requests.
        if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
            let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
            if origin.split("://").nth(1).unwrap_or("") != host {
                return ApiError::forbidden("cross-origin MCP requests are not allowed").into_response();
            }
        }
        let a = match self.access(&who, &params.pid, &headers, params.actor.as_deref()) {
            Ok(a) => a,
            Err(e) => return e.into_response(),
        };
        let app = match self.app(&params.pid) {
            Ok(a) => a,
            Err(e) => return e.into_response(),
        };
        let body = match Bytes::from_request(request, &()).await {
            Ok(b) => b,
            Err(e) => return ApiError::bad_request(e.body_text()).into_response(),
        };
        let msg: Value = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(e) => return Json(json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": format!("parse error: {e}")}})).into_response(),
        };
        let actor = a.actor;
        let out = tokio::task::spawn_blocking(move || match &msg {
            Value::Array(batch) => {
                let rs: Vec<Value> = batch.iter().filter_map(|m| mcp_handle(&app, m, &actor)).collect();
                if rs.is_empty() { None } else { Some(Value::Array(rs)) }
            }
            single => mcp_handle(&app, single, &actor),
        })
        .await;
        match out {
            Ok(Some(v)) => Json(v).into_response(),
            Ok(None) => StatusCode::ACCEPTED.into_response(),
            Err(e) => ie(e).into_response(),
        }
    }

    // -------------------------------------------------------------- docs

    async fn get_devices(&self, _req: Req) -> Result<JsonObject, ApiError> {
        Ok(as_object(json!({"devices": devices::all(), "commands": command_docs()})))
    }

    async fn describe(&self, params: DescribeParams, _request: Request) -> Response {
        match summary::describe(params.topic.as_deref().unwrap_or("overview")) {
            Ok(s) => text(s),
            Err(e) => ApiError::bad_request(e).into_response(),
        }
    }

    async fn llms_txt(&self, _request: Request) -> Response {
        text(llms_txt())
    }

    async fn openapi_json(&self, _request: Request) -> Response {
        ([(header::CONTENT_TYPE, "application/json"), (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")], OPENAPI_JSON).into_response()
    }

    // ------------------------------------------------------------- admin

    async fn admin_stats(&self, _who: Who, _req: Req) -> Result<AdminStats, ApiError> {
        let t = self.db.admin_totals(db::now()).map_err(ie)?;
        let (open, clients) = self.hub.load();
        Ok(AdminStats {
            users: t.users,
            banned_users: t.banned_users,
            active_users_7d: t.active_users_7d,
            active_users_30d: t.active_users_30d,
            new_users_30d: t.new_users_30d,
            projects: t.projects,
            new_projects_30d: t.new_projects_30d,
            open_projects: open as i64,
            clients: clients as i64,
            samples_bytes: t.samples_bytes,
        })
    }

    async fn admin_list_users(&self, _who: Who, _req: Req, params: AdminListUsersParams) -> Result<AdminUserList, ApiError> {
        let (offset, limit) = page(params.offset, params.limit);
        let (total, rows) = self.db.admin_users(params.q.as_deref().unwrap_or("").trim(), params.banned, offset, limit).map_err(ie)?;
        Ok(AdminUserList { total, users: rows.iter().map(admin_user_out).collect() })
    }

    async fn admin_get_user(&self, _who: Who, _req: Req, params: AdminGetUserParams) -> Result<AdminUserDetail, ApiError> {
        let user = self.admin_user(&params.uid)?;
        let rows = self.db.admin_projects_of(&params.uid).map_err(ie)?;
        let projects = tokio::task::block_in_place(|| rows.iter().map(|(p, role)| self.admin_project_out(p, Some(role.clone()))).collect());
        Ok(AdminUserDetail { user, projects })
    }

    async fn admin_ban_user(&self, _who: Who, _req: Req, params: AdminBanUserParams, body: Option<BanRequest>) -> Result<AdminUser, ApiError> {
        let body = body.unwrap_or(BanRequest { reason: None, by: None, rotate_agent_tokens: None });
        let clean = |s: Option<String>, max: usize| s.map(|s| s.trim().chars().filter(|c| !c.is_control()).take(max).collect::<String>()).filter(|s| !s.is_empty());
        let (reason, by) = (clean(body.reason, 500), clean(body.by, 200));
        let uid = params.uid;
        if !self.db.ban(&uid, reason.as_deref(), by.as_deref()).map_err(ie)? {
            return Err(no_user(&uid));
        }
        // sessions are gone (no new request gets through); now the connections already open
        let _ = self.kicks.send(Kick::User(uid.clone()));
        let mut rotated = 0;
        if body.rotate_agent_tokens.unwrap_or(true) {
            for (p, _) in self.db.admin_projects_of(&uid).map_err(ie)? {
                match self.hub.new_agent_token(&p.id) {
                    Ok(_) => {
                        let _ = self.kicks.send(Kick::Agents(p.id.clone()));
                        rotated += 1;
                    }
                    Err(e) => eprintln!("admin: could not replace the agent token of project {}: {e}", p.id),
                }
            }
        }
        println!("admin: banned user {uid} (by {}; reason: {}; {rotated} agent tokens replaced)", by.as_deref().unwrap_or("?"), reason.as_deref().unwrap_or("-"));
        self.admin_user(&uid)
    }

    async fn admin_unban_user(&self, _who: Who, _req: Req, params: AdminUnbanUserParams) -> Result<AdminUser, ApiError> {
        if !self.db.unban(&params.uid).map_err(ie)? {
            return Err(no_user(&params.uid));
        }
        println!("admin: lifted the ban of user {}", params.uid);
        self.admin_user(&params.uid)
    }

    async fn admin_list_projects(&self, _who: Who, _req: Req, params: AdminListProjectsParams) -> Result<AdminProjectList, ApiError> {
        let (offset, limit) = page(params.offset, params.limit);
        let (total, rows) = self.db.admin_projects(params.q.as_deref().unwrap_or("").trim(), offset, limit).map_err(ie)?;
        let projects = tokio::task::block_in_place(|| rows.iter().map(|p| self.admin_project_out(p, None)).collect());
        Ok(AdminProjectList { total, projects })
    }

    async fn admin_transfer_project(&self, _who: Who, _req: Req, params: AdminTransferProjectParams, body: TransferRequest) -> Result<AdminProject, ApiError> {
        let pid = params.pid;
        let row = self.db.admin_project(&pid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no project \"{pid}\"")))?;
        let to = body.to.trim();
        let user = if to.contains('@') {
            match db::normalize_email(to) {
                Some(e) => self.db.user_by_email(&e).map_err(ie)?,
                None => None,
            }
        } else {
            self.db.user(to).map_err(ie)?
        };
        let user = user.ok_or_else(|| ApiError::bad_request(format!("no user \"{to}\": give the id or email of someone who has signed in")))?;
        if user.id != row.owner.id {
            if self.db.is_banned(&user.id).map_err(ie)? {
                return Err(ApiError::bad_request(format!("{} is banned: lift the ban first", user.email)));
            }
            if self.db.role_in(&pid, &user.id).map_err(ie)?.is_none() {
                self.db.add_member(&pid, &user.id, "editor").map_err(ie)?;
            }
            self.db.transfer(&pid, &row.owner.id, &user.id).map_err(ie)?;
            println!("admin: project {pid} handed from {} to {}", row.owner.email, user.email);
        }
        let row = self.db.admin_project(&pid).map_err(ie)?.ok_or_else(|| ApiError::not_found(format!("no project \"{pid}\"")))?;
        Ok(self.admin_project_out(&row, None))
    }
}

fn llms_txt() -> String {
    let mut s = String::from("# Web DAW\n\n> A server-side digital audio workstation that people and agents work on together. Every change is a typed command; batches are atomic and undoable.\n\n");
    s.push_str("## Connect\n\nEach project has an agent token: its owner and contributors find it in the project's Agents tab. With it, for project `<id>`:\n\n");
    s.push_str("- MCP (streamable HTTP): POST /mcp/<id> with header `Authorization: Bearer <token>`. Add `?actor=<name>` so your edits are labelled.\n");
    s.push_str("- MCP (stdio): `daw mcp --url <server> --project <id> --token <token>`\n");
    s.push_str("- REST: every MCP tool is also `POST /api/projects/<id>/tool/<name>` with the arguments as JSON. Plain reads: GET /api/projects/<id>/summary, GET /api/projects/<id>/read?id=, GET /api/describe?topic=\n");
    s.push_str("- Events: WebSocket /api/projects/<id>/ws?token=<token>\n\n");
    s.push_str("The whole HTTP API is described in /openapi.json, readable at /docs/api/.\n\n## Tools\n\n");
    for t in tools::tool_list().as_array().unwrap() {
        s.push_str(&format!("- `{}`: {}\n", t["name"].as_str().unwrap(), t["description"].as_str().unwrap()));
    }
    s.push_str("\n## Reference\n\n```\n");
    s.push_str(&summary::describe("overview").unwrap_or_default());
    s.push_str("```\n");
    s
}

// ------------------------------------------------------------------- admin

/// Offset and limit of a page: from 0, 50 by default, at most 200.
fn page(offset: Option<i64>, limit: Option<i64>) -> (i64, i64) {
    (offset.unwrap_or(0).max(0), limit.unwrap_or(50).clamp(1, 200))
}

fn no_user(id: &str) -> ApiError {
    ApiError::not_found(format!("no user \"{id}\""))
}

fn admin_user_out(r: &db::AdminUserRow) -> AdminUser {
    AdminUser {
        id: r.user.id.clone(),
        email: r.user.email.clone(),
        name: r.user.name.clone(),
        picture: r.user.picture.clone(),
        created: r.created,
        last_seen: r.last_seen,
        projects_owned: r.projects_owned,
        projects_shared: r.projects_shared,
        samples: r.samples,
        samples_bytes: r.samples_bytes,
        banned: r.banned_at.is_some(),
        banned_at: r.banned_at,
        ban_reason: r.ban_reason.clone(),
        banned_by: r.banned_by.clone(),
    }
}

/// Bytes used by a folder and everything in it (links are not followed).
fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// When the song in this folder last changed (its `project.json`), else `fallback`.
fn song_updated(dir: &Path, fallback: i64) -> i64 {
    std::fs::metadata(dir.join("project.json")).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(fallback)
}

impl Server {
    fn admin_user(&self, id: &str) -> Result<AdminUser, ApiError> {
        self.db.admin_user(id).map_err(ie)?.map(|r| admin_user_out(&r)).ok_or_else(|| no_user(id))
    }

    /// Reads the project's folder (its size): call outside the async workers for many.
    fn admin_project_out(&self, p: &db::AdminProjectRow, role: Option<String>) -> AdminProject {
        let dir = self.hub.dir(&p.id);
        AdminProject {
            id: p.id.clone(),
            name: p.name.clone(),
            owner: user_out(&p.owner),
            owner_banned: p.owner_banned,
            role,
            members: p.members,
            created: p.created,
            updated: song_updated(&dir, p.created),
            bytes: dir_size(&dir) as i64,
            open: self.hub.is_open(&p.id),
            clients: self.hub.clients(&p.id) as i64,
        }
    }
}

// --------------------------------------------------------------- websocket

/// How often a quiet WebSocket is pinged.
const WS_PING_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

async fn ws_session(app: Arc<App>, socket: WebSocket, who: Who, mut kicks: tokio::sync::broadcast::Receiver<Kick>) {
    app.clients.fetch_add(1, Ordering::Relaxed);
    let (mut tx, mut rx) = socket.split();
    let mut events = app.events.subscribe();
    let mut audio = app.audio.subscribe();
    let mut listening = false;
    static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let session = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    let hello = {
        let p = app.project();
        json!({"type": "hello", "revision": p.revision, "sample_rate": p.sample_rate})
    };
    // Proxies close a WebSocket that stays quiet (Cloudflare after 100 s): ping well before that.
    // The browser answers on its own.
    let mut keepalive = tokio::time::interval_at(tokio::time::Instant::now() + WS_PING_EVERY, WS_PING_EVERY);
    if tx.send(Message::Text(hello.to_string())).await.is_ok() {
        loop {
            tokio::select! {
                _ = keepalive.tick() => {
                    if tx.send(Message::Ping(Vec::new())).await.is_err() { break; }
                }
                ev = events.recv() => match ev {
                    Ok(s) => {
                        if tx.send(Message::Text(s)).await.is_err() { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        // the client missed events: tell it to refetch
                        if tx.send(Message::Text(json!({"type": "resync"}).to_string())).await.is_err() { break; }
                    }
                    Err(_) => break,
                },
                chunk = audio.recv() => match chunk {
                    Ok(bytes) => {
                        if listening && tx.send(Message::Binary(bytes.to_vec())).await.is_err() { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                },
                msg = rx.next() => match msg {
                    Some(Ok(Message::Text(t))) => {
                        let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                        match v.get("type").and_then(|x| x.as_str()) {
                            Some("audio") => {
                                let on = v.get("on").and_then(|x| x.as_bool()).unwrap_or(false);
                                if on != listening {
                                    listening = on;
                                    if on { app.listeners.fetch_add(1, Ordering::Relaxed); } else { app.listeners.fetch_sub(1, Ordering::Relaxed); }
                                }
                            }
                            Some("note") => {
                                if let (Some(track), Some(pitch)) = (v.get("track").and_then(|x| x.as_str()), v.get("pitch").and_then(|x| x.as_u64())) {
                                    let vel = v.get("velocity").and_then(|x| x.as_u64()).unwrap_or(100).clamp(1, 127) as u8;
                                    let on = v.get("on").and_then(|x| x.as_bool()).unwrap_or(true);
                                    app.send(Ctl::Note { track: track.to_string(), pitch: pitch.min(127) as u8, vel, on });
                                }
                            }
                            // which devices this client is looking at: {"type":"probe","devices":[{"id":"bass/eq","fft":true}]}
                            Some("probe") => {
                                let list: Vec<(String, bool)> = v
                                    .get("devices")
                                    .and_then(|d| d.as_array())
                                    .map(|a| a.iter().filter_map(|d| Some((d.get("id")?.as_str()?.to_string(), d.get("fft").and_then(|x| x.as_bool()).unwrap_or(false)))).take(32).collect())
                                    .unwrap_or_default();
                                app.probe_owner.store(if list.is_empty() { 0 } else { session }, Ordering::Relaxed);
                                app.send(Ctl::Probe(list));
                            }
                            // a control being dragged: heard at once, saved only when the client commits it
                            Some("param") => {
                                let (Some(id), Some(params)) = (v.get("device").and_then(|x| x.as_str()), v.get("params").and_then(|x| x.as_object())) else { continue };
                                let project = app.project();
                                let Some(spec) = project.find_device(id).and_then(|(_, d)| devices::spec(&d.kind)) else { continue };
                                for (name, value) in params {
                                    if let (Some(ps), Some(x)) = (spec.param(name), value.as_f64().filter(|x| x.is_finite())) {
                                        app.send(Ctl::Param { device: id.to_string(), name: name.clone(), value: x.clamp(ps.min, ps.max) });
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                },
                kick = kicks.recv() => match kick {
                    Ok(k) if who.kicked_by(&k) => {
                        // 4401: this connection's credentials are no longer valid
                        let frame = axum::extract::ws::CloseFrame { code: 4401, reason: "access revoked".into() };
                        let _ = tx.send(Message::Close(Some(frame))).await;
                        break;
                    }
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => break,
                },
            }
        }
    }
    if listening {
        app.listeners.fetch_sub(1, Ordering::Relaxed);
    }
    if app.probe_owner.compare_exchange(session, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
        app.send(Ctl::Probe(vec![]));
    }
    app.clients.fetch_sub(1, Ordering::Relaxed);
}

// --------------------------------------------------------------------- mcp

const MCP_INSTRUCTIONS: &str = "Web DAW: compose, mix and render music by applying commands to a project. Start with get_project, read `describe overview` once for the time, pitch and command formats, then use apply with batches of commands. Use render and analyze to check the sound, since you cannot hear it.";

pub fn mcp_handle(app: &Arc<App>, msg: &Value, actor: &str) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or(Value::Null);
    let result: Result<Value, (i64, String)> = match method {
        "initialize" => {
            let version = params.get("protocolVersion").and_then(|v| v.as_str()).unwrap_or("2025-06-18");
            Ok(json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "web-daw", "version": env!("CARGO_PKG_VERSION")},
                "instructions": MCP_INSTRUCTIONS
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({"tools": tools::tool_list()})),
        "tools/call" => {
            let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(Value::Null);
            match tools::call(app, name, &args, actor) {
                Ok(o) => {
                    let mut content = vec![json!({"type": "text", "text": o.text})];
                    if let Some(png) = o.image {
                        content.push(json!({"type": "image", "data": base64::engine::general_purpose::STANDARD.encode(png), "mimeType": "image/png"}));
                    }
                    Ok(json!({"content": content, "isError": false}))
                }
                Err(e) => Ok(json!({"content": [{"type": "text", "text": e}], "isError": true})),
            }
        }
        "resources/list" => Ok(json!({"resources": []})),
        "prompts/list" => Ok(json!({"prompts": []})),
        m if m.starts_with("notifications/") => return None,
        other => Err((-32601, format!("method not found: {other}"))),
    };
    // notifications (no id) get no response
    let id = id?;
    Some(match result {
        Ok(r) => json!({"jsonrpc": "2.0", "id": id, "result": r}),
        Err((code, message)) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}),
    })
}

// ------------------------------------------------------------------ import

/// Bring an existing project folder into the data directory, owned by `owner` (an email: a
/// later Google sign-in with that address claims the account). Returns the new project id.
pub fn import_project(data: &Path, src: &Path, owner: &str, name: Option<&str>) -> anyhow::Result<String> {
    let email = db::normalize_email(owner).ok_or_else(|| anyhow::anyhow!("\"{owner}\" is not an email address"))?;
    let song: crate::model::Project = serde_json::from_str(&std::fs::read_to_string(src.join("project.json")).map_err(|e| anyhow::anyhow!("{} has no readable project.json: {e}", src.display()))?)?;
    std::fs::create_dir_all(data.join("projects"))?;
    let db = Db::open(&data.join("daw.sqlite"))?;
    let user = db.user_for_email(&email, None)?;
    let id = db::new_id(10);
    let dest = data.join("projects").join(&id);
    copy_dir(src, &dest)?;
    let name = name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).unwrap_or(song.name.clone());
    // the song carries the project's name too (as renaming a project does)
    if name != song.name {
        let mut store = crate::store::Store::open(&dest)?;
        store.apply(&[serde_json::json!({"cmd": "set_project", "name": name})], "import", "Name the project", false, None).map_err(|e| anyhow::anyhow!("{}", e.message))?;
    }
    // a fresh agent token: the old folder's token was the old server's
    crate::hub::write_private(&dest.join(".token"), &db::new_secret())?;
    db.create_project(&id, &name, &user.id)?;
    Ok(id)
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let to = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}
