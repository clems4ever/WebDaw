//! The multi-tenant server end to end: the real router on an ephemeral port, a temporary data
//! directory, and `fake-google` (tools/fake-google) as the identity provider. Every test signs in
//! through the real OAuth flow: the server sends the browser to the provider, the test picks an
//! account on its consent page, and the provider sends the browser back with a code.

use daw::api::gen::OPERATIONS;
use daw::auth::OAuthProvider;
use daw::web::{self, Config, Server};
use fake_google::FakeUser;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CLIENT_ID: &str = "test-client";
const CLIENT_SECRET: &str = "test-secret";
const ADMIN_TOKEN: &str = "test-admin-token-0123456789abcdef0123456789";

struct Env {
    rt: tokio::runtime::Runtime,
    url: String,
    fake: String,
    data: PathBuf,
    _server: Arc<Server>,
}

struct Resp {
    status: u16,
    body: String,
    headers: HashMap<String, Vec<String>>,
}

impl Resp {
    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|e| panic!("not JSON ({e}): {}", self.body))
    }
    fn header(&self, k: &str) -> Option<&str> {
        self.headers.get(&k.to_lowercase()).and_then(|v| v.first()).map(|s| s.as_str())
    }
    fn cookie(&self, name: &str) -> Option<String> {
        self.headers.get("set-cookie")?.iter().find_map(|c| c.strip_prefix(&format!("{name}=")).map(|v| v.split(';').next().unwrap_or("").to_string()))
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().redirects(0).timeout(Duration::from_secs(30)).build()
}

fn send(method: &str, url: &str, cookie: Option<&str>, headers: &[(&str, &str)], body: Option<&[u8]>, ctype: &str) -> Resp {
    let mut req = agent().request(method, url);
    if let Some(c) = cookie {
        req = req.set("Cookie", c);
    }
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let r = match body {
        Some(b) => req.set("Content-Type", ctype).send_bytes(b),
        None => req.call(),
    };
    let resp = match r {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => panic!("{method} {url}: {e}"),
    };
    let mut headers: HashMap<String, Vec<String>> = HashMap::new();
    for name in resp.headers_names() {
        headers.insert(name.to_lowercase(), resp.all(&name).iter().map(|s| s.to_string()).collect());
    }
    Resp { status: resp.status(), headers, body: resp.into_string().unwrap_or_default() }
}

/// A signed-in person (or nobody, with `cookie: None`).
struct Client<'a> {
    env: &'a Env,
    cookie: Option<String>,
}

impl Client<'_> {
    fn get(&self, path: &str) -> Resp {
        send("GET", &format!("{}{path}", self.env.url), self.cookie.as_deref(), &[], None, "")
    }
    fn json(&self, method: &str, path: &str, body: Value) -> Resp {
        send(method, &format!("{}{path}", self.env.url), self.cookie.as_deref(), &[], Some(body.to_string().as_bytes()), "application/json")
    }
    fn post(&self, path: &str, body: Value) -> Resp {
        self.json("POST", path, body)
    }
    fn patch(&self, path: &str, body: Value) -> Resp {
        self.json("PATCH", path, body)
    }
    fn delete(&self, path: &str) -> Resp {
        send("DELETE", &format!("{}{path}", self.env.url), self.cookie.as_deref(), &[], None, "")
    }
    fn bytes(&self, path: &str, body: &[u8]) -> Resp {
        send("POST", &format!("{}{path}", self.env.url), self.cookie.as_deref(), &[], Some(body), "application/octet-stream")
    }
}

fn web_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("daw-web-{}", daw::db::new_id(8)));
    std::fs::create_dir_all(dir.join("docs/api")).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><title>Web DAW app</title>").unwrap();
    std::fs::write(dir.join("docs/api/index.html"), "<!doctype html><title>API reference</title>").unwrap();
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(dir.join("assets/main-abc123.js"), "console.log('app')").unwrap();
    dir
}

fn start(users: Vec<FakeUser>) -> Env {
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build().unwrap();
    let fake_cfg = fake_google::Config { client_id: CLIENT_ID.into(), client_secret: CLIENT_SECRET.into(), redirect_uris: vec![], users };
    let fake = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, fake_google::router(fake_cfg)).await.unwrap() });
        url
    });
    let data = std::env::temp_dir().join(format!("daw-api-{}", daw::db::new_id(8)));
    let (url, server) = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let oauth = OAuthProvider { client_id: CLIENT_ID.into(), client_secret: CLIENT_SECRET.into(), auth_url: format!("{fake}/o/oauth2/v2/auth"), token_url: format!("{fake}/token"), userinfo_url: format!("{fake}/v1/userinfo") };
        let server = Server::open(Config { data: data.clone(), web: web_dir(), public_url: url.clone(), oauth: Some(oauth), admin_token: Some(ADMIN_TOKEN.into()) }).unwrap();
        let router = web::router(server.clone());
        tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
        (url, server)
    });
    Env { rt, url, fake, data, _server: server }
}

fn query(url: &str) -> HashMap<String, String> {
    url.split_once('?').map(|(_, q)| q).unwrap_or("").split('&').filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), daw::auth::decode(v))).collect()
}

impl Env {
    fn anon(&self) -> Client<'_> {
        Client { env: self, cookie: None }
    }

    /// Start signing in: the redirect to the provider and the cookie holding the state.
    fn begin(&self, next: &str) -> (String, String) {
        let r = self.anon().get(&format!("/auth/google/login?next={}", daw::auth::encode(next)));
        assert_eq!(r.status, 302, "{}", r.body);
        (r.header("location").unwrap().to_string(), format!("daw_oauth={}", r.cookie("daw_oauth").unwrap()))
    }

    /// Pick an account on the provider's consent page; returns where the provider sends the browser.
    fn choose(&self, consent_url: &str, email: &str, name: Option<&str>) -> Resp {
        let page = send("GET", consent_url, None, &[], None, "");
        assert_eq!(page.status, 200, "{}", page.body);
        let q = query(consent_url);
        let mut url = format!("{}/o/oauth2/v2/auth/choose?client_id={}&redirect_uri={}&state={}&email={}", self.fake, daw::auth::encode(&q["client_id"]), daw::auth::encode(&q["redirect_uri"]), daw::auth::encode(&q["state"]), daw::auth::encode(email));
        if let Some(n) = name {
            url.push_str(&format!("&name={}", daw::auth::encode(n)));
        }
        send("GET", &url, None, &[], None, "")
    }

    /// Sign in through the whole flow as `email` (added to the provider with `name` if new).
    fn sign_in_as(&self, email: &str, name: Option<&str>) -> Client<'_> {
        let (consent, oauth) = self.begin("/p/somewhere?x=1");
        let back = self.choose(&consent, email, name);
        assert_eq!(back.status, 302, "{}", back.body);
        let callback = back.header("location").unwrap().to_string();
        let r = send("GET", &callback, Some(&oauth), &[], None, "");
        assert_eq!(r.status, 302, "{}", r.body);
        assert_eq!(r.header("location"), Some("/p/somewhere?x=1"), "{:?}", r.headers);
        let session = r.cookie("daw_session").unwrap_or_else(|| panic!("no session: {:?}", r.headers));
        Client { env: self, cookie: Some(format!("daw_session={session}")) }
    }

    fn sign_in(&self, email: &str) -> Client<'_> {
        self.sign_in_as(email, None)
    }
}

fn wav(seconds: f64) -> Vec<u8> {
    let n = (seconds * 48000.0) as usize;
    let frames: Vec<[f64; 2]> = (0..n).map(|i| {
        let v = (i as f64 / 48000.0 * 440.0 * std::f64::consts::TAU).sin() * 0.5;
        [v, v]
    }).collect();
    daw::wav::encode(&frames, 48000, daw::wav::BitDepth::I16, false)
}

fn new_project(c: &Client, name: &str) -> String {
    let r = c.post("/api/projects", json!({"name": name}));
    assert_eq!(r.status, 201, "{}", r.body);
    r.json()["id"].as_str().unwrap().to_string()
}

// ------------------------------------------------------------------------ auth

#[test]
fn signing_in_with_google() {
    let mut unverified = FakeUser::new("Mallory", "mallory@example.com");
    unverified.email_verified = false;
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com"), unverified]);
    let anon = env.anon();
    assert_eq!(anon.get("/auth/config").json(), json!({"google": true}));
    assert_eq!(anon.get("/api/me").status, 401);

    // the redirect carries what Google needs
    let (consent, oauth_cookie) = env.begin("/p/abc");
    assert!(consent.starts_with(&format!("{}/o/oauth2/v2/auth?", env.fake)), "{consent}");
    let q = query(&consent);
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["redirect_uri"], format!("{}/auth/google/callback", env.url));
    assert_eq!(q["response_type"], "code");
    assert!(q["scope"].contains("email") && q["scope"].contains("openid"));
    assert!(oauth_cookie.contains(&daw::auth::encode(&q["state"])) || daw::auth::decode(&oauth_cookie).contains(&q["state"]));

    // through the consent page and back: signed in
    let ada = env.sign_in("ada@example.com");
    let me = ada.get("/api/me").json();
    assert_eq!(me["email"], "ada@example.com");
    assert_eq!(me["name"], "Ada Lovelace");
    // signing in again is the same account
    let again = env.sign_in("ada@example.com");
    assert_eq!(again.get("/api/me").json()["id"], me["id"]);

    // a callback with a state the browser never had
    let (consent, cookie) = env.begin("/");
    let back = env.choose(&consent, "ada@example.com", None);
    let forged = back.header("location").unwrap().replace(&format!("state={}", daw::auth::encode(&query(&consent)["state"])), "state=forged");
    let r = send("GET", &forged, Some(&cookie), &[], None, "");
    assert_eq!(r.status, 302);
    assert!(r.header("location").unwrap().starts_with("/?auth_error="), "{:?}", r.header("location"));
    assert!(r.cookie("daw_session").is_none());
    // no state cookie at all (link opened in another browser)
    let back = env.choose(&env.begin("/").0, "ada@example.com", None);
    let r = send("GET", back.header("location").unwrap(), None, &[], None, "");
    assert!(daw::auth::decode(r.header("location").unwrap()).contains("another browser"));

    // a code the provider never issued (or one already used)
    let (consent, cookie) = env.begin("/");
    let state = query(&consent)["state"].clone();
    let r = send("GET", &format!("{}/auth/google/callback?code=4/bogus&state={}", env.url, daw::auth::encode(&state)), Some(&cookie), &[], None, "");
    let to = daw::auth::decode(r.header("location").unwrap());
    assert!(to.starts_with("/?auth_error=") && to.contains("refused"), "{to}");

    // the person cancelled on the consent page
    let (consent, cookie) = env.begin("/");
    let state = query(&consent)["state"].clone();
    let r = send("GET", &format!("{}/auth/google/callback?error=access_denied&state={state}", env.url), Some(&cookie), &[], None, "");
    assert!(daw::auth::decode(r.header("location").unwrap()).contains("cancelled"));

    // an account whose email Google has not verified
    let (consent, cookie) = env.begin("/");
    let back = env.choose(&consent, "mallory@example.com", None);
    let r = send("GET", back.header("location").unwrap(), Some(&cookie), &[], None, "");
    assert!(daw::auth::decode(r.header("location").unwrap()).contains("not verified"), "{:?}", r.header("location"));
    assert!(r.cookie("daw_session").is_none());

    // somewhere off this server is not a place to return to
    let (consent, cookie) = env.begin("https://evil.example/");
    let back = env.choose(&consent, "ada@example.com", None);
    let r = send("GET", back.header("location").unwrap(), Some(&cookie), &[], None, "");
    assert_eq!(r.header("location"), Some("/"));

    // signing out ends the session
    let r = ada.post("/auth/logout", json!({}));
    assert_eq!(r.status, 204);
    assert_eq!(r.cookie("daw_session").as_deref(), Some(""));
    assert_eq!(ada.get("/api/me").status, 401);
    assert_eq!(again.get("/api/me").status, 200, "other sessions stay");

    // a session past its expiry no longer works
    let conn = rusqlite::Connection::open(env.data.join("daw.sqlite")).unwrap();
    conn.execute("UPDATE sessions SET expires = 1", []).unwrap();
    assert_eq!(again.get("/api/me").status, 401);
    let _ = &env.rt;
}

#[test]
fn signing_in_needs_a_configured_provider() {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
    let data = std::env::temp_dir().join(format!("daw-api-{}", daw::db::new_id(8)));
    let url = rt.block_on(async {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let server = Server::open(Config { data, web: web_dir(), public_url: url.clone(), oauth: None, admin_token: None }).unwrap();
        tokio::spawn(async move { axum::serve(l, web::router(server)).await.unwrap() });
        url
    });
    assert_eq!(send("GET", &format!("{url}/auth/config"), None, &[], None, "").body, r#"{"google":false}"#);
    assert_eq!(send("GET", &format!("{url}/auth/google/login"), None, &[], None, "").status, 404);
    let r = send("GET", &format!("{url}/auth/google/callback?code=x&state=y"), None, &[], None, "");
    assert!(r.header("location").unwrap().starts_with("/?auth_error="));
    // without an admin token, the admin API is off
    let r = send("GET", &format!("{url}/api/admin/stats"), None, &[("Authorization", "Bearer anything-at-all-anything-at-all-anything")], None, "");
    assert_eq!(r.status, 401);
    assert!(r.json()["error"].as_str().unwrap().contains("admin API is off"));
}

// -------------------------------------------------------------------- projects

#[test]
fn projects_contributors_and_roles() {
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com"), FakeUser::new("Alan Turing", "alan@example.com"), FakeUser::new("Grace Hopper", "grace@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let alan = env.sign_in("alan@example.com");
    assert_eq!(ada.get("/api/projects").json(), json!([]));
    assert_eq!(ada.post("/api/projects", json!({"name": "  "})).status, 400);

    let id = new_project(&ada, "First Song");
    let p = ada.get(&format!("/api/projects/{id}")).json();
    assert_eq!(p["name"], "First Song");
    assert_eq!(p["role"], "owner");
    assert_eq!(p["owner"]["email"], "ada@example.com");
    assert_eq!(p["members"], 1);
    assert!(p["tempo"].as_f64().unwrap() > 0.0 && p["tracks"] == 1, "a new song has its master track: {p}");
    assert!(env.data.join("projects").join(&id).join("project.json").exists());
    let second = new_project(&ada, "Second");
    assert_eq!(ada.get("/api/projects").json().as_array().unwrap().len(), 2);

    // someone else's project does not exist for them
    assert_eq!(alan.get(&format!("/api/projects/{id}")).status, 404);
    assert_eq!(alan.get(&format!("/api/projects/{id}/state")).status, 404);
    assert_eq!(alan.get("/api/projects").json(), json!([]));

    // renaming renames the song too
    let r = ada.patch(&format!("/api/projects/{id}"), json!({"name": "Night Drive"}));
    assert_eq!(r.json()["name"], "Night Drive");
    assert_eq!(ada.get(&format!("/api/projects/{id}/state")).json()["project"]["name"], "Night Drive");

    // contributors: someone who has signed in, and someone who has not (an invitation)
    assert_eq!(ada.post(&format!("/api/projects/{id}/members"), json!({"email": "not an email"})).status, 400);
    assert_eq!(ada.post(&format!("/api/projects/{id}/members"), json!({"email": "x@example.com", "role": "owner"})).status, 400);
    let m = ada.post(&format!("/api/projects/{id}/members"), json!({"email": "Alan@Example.com"}));
    assert_eq!(m.status, 201, "{}", m.body);
    let alan_id = m.json()["id"].as_str().unwrap().to_string();
    assert_eq!(m.json()["pending"], false);
    assert_eq!(ada.post(&format!("/api/projects/{id}/members"), json!({"email": "alan@example.com"})).status, 409);
    let inv = ada.post(&format!("/api/projects/{id}/members"), json!({"email": "grace@example.com", "role": "editor"})).json();
    assert_eq!(inv["pending"], true);
    assert!(inv["id"].as_str().unwrap().starts_with("inv-"));
    let members = ada.get(&format!("/api/projects/{id}/members")).json();
    assert_eq!(members.as_array().unwrap().len(), 3);

    // the invitation becomes a membership when Grace first signs in
    let grace = env.sign_in("grace@example.com");
    let p = grace.get(&format!("/api/projects/{id}")).json();
    assert_eq!(p["role"], "editor");
    assert_eq!(p["members"], 3);
    assert!(!ada.get(&format!("/api/projects/{id}/members")).json().as_array().unwrap().iter().any(|m| m["pending"] == true));

    // editors edit the song but do not manage the project
    let r = alan.post(&format!("/api/projects/{id}/commands"), json!({"commands": [{"cmd": "add_track", "name": "Bass", "preset": "saw_bass"}]}));
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(alan.patch(&format!("/api/projects/{id}"), json!({"name": "Mine"})).status, 403);
    assert_eq!(alan.post(&format!("/api/projects/{id}/members"), json!({"email": "zed@example.com"})).status, 403);
    assert_eq!(alan.delete(&format!("/api/projects/{id}")).status, 403);
    assert_eq!(alan.post(&format!("/api/projects/{id}/agent-token"), json!({})).status, 403);
    let grace_id = grace.get("/api/me").json()["id"].as_str().unwrap().to_string();
    assert_eq!(alan.delete(&format!("/api/projects/{id}/members/{grace_id}")).status, 403);
    // the owner stays owner until handing over
    let ada_id = ada.get("/api/me").json()["id"].as_str().unwrap().to_string();
    assert_eq!(ada.patch(&format!("/api/projects/{id}/members/{ada_id}"), json!({"role": "editor"})).status, 400);
    assert_eq!(ada.delete(&format!("/api/projects/{id}/members/{ada_id}")).status, 400);

    // handing over: Alan becomes owner, Ada an editor
    let r = ada.patch(&format!("/api/projects/{id}/members/{alan_id}"), json!({"role": "owner"}));
    assert_eq!(r.json()["role"], "owner");
    assert_eq!(ada.get(&format!("/api/projects/{id}")).json()["role"], "editor");
    assert_eq!(alan.get(&format!("/api/projects/{id}")).json()["owner"]["email"], "alan@example.com");
    assert_eq!(ada.patch(&format!("/api/projects/{id}"), json!({"name": "x"})).status, 403);
    // an invitation can be cancelled
    let inv = alan.post(&format!("/api/projects/{id}/members"), json!({"email": "later@example.com"})).json();
    assert_eq!(alan.patch(&format!("/api/projects/{id}/members/{}", inv["id"].as_str().unwrap()), json!({"role": "owner"})).status, 400);
    assert_eq!(alan.delete(&format!("/api/projects/{id}/members/{}", inv["id"].as_str().unwrap())).status, 204);
    assert_eq!(alan.delete(&format!("/api/projects/{id}/members/nobody")).status, 404);
    // the owner removes Grace; Ada leaves
    assert_eq!(alan.delete(&format!("/api/projects/{id}/members/{grace_id}")).status, 204);
    assert_eq!(grace.get(&format!("/api/projects/{id}")).status, 404);
    assert_eq!(ada.delete(&format!("/api/projects/{id}/members/{ada_id}")).status, 204);
    assert_eq!(ada.get("/api/projects").json().as_array().unwrap().len(), 1);

    // deleting removes the song
    assert_eq!(alan.delete(&format!("/api/projects/{id}")).status, 204);
    assert!(!env.data.join("projects").join(&id).exists());
    assert_eq!(alan.get(&format!("/api/projects/{id}")).status, 404);
    assert_eq!(ada.get(&format!("/api/projects/{second}")).status, 200);
}

#[test]
fn agent_tokens() {
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    let id = new_project(&ada, "Agents");
    let other = new_project(&ada, "Other");
    let token = ada.get(&format!("/api/projects/{id}/agent-token")).json()["token"].as_str().unwrap().to_string();
    let auth = format!("Bearer {token}");
    let r = send("GET", &format!("{}/api/projects/{id}/state", env.url), None, &[("Authorization", &auth)], None, "");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/history?token={token}", env.url), None, &[], None, "").status, 200);
    // agents edit, labelled with their name
    let r = send("POST", &format!("{}/api/projects/{id}/tool/apply", env.url), None, &[("Authorization", &auth)], Some(json!({"actor": "claude", "commands": [{"cmd": "set_project", "tempo": 99}]}).to_string().as_bytes()), "application/json");
    assert_eq!(r.status, 200, "{}", r.body);
    let h = ada.get(&format!("/api/projects/{id}/history")).json();
    assert_eq!(h["history"].as_array().unwrap().last().unwrap()["actor"], "claude");
    // only on their project, and not the person-only parts
    assert_eq!(send("GET", &format!("{}/api/projects/{other}/state", env.url), None, &[("Authorization", &auth)], None, "").status, 401);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/members", env.url), None, &[("Authorization", &auth)], None, "").status, 401);
    assert_eq!(send("GET", &format!("{}/api/projects", env.url), None, &[("Authorization", &auth)], None, "").status, 401);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}", env.url), None, &[("Authorization", &auth)], None, "").status, 200);

    // MCP
    let mcp = |body: Value, auth: &str| send("POST", &format!("{}/mcp/{id}?actor=bot", env.url), None, &[("Authorization", auth)], Some(body.to_string().as_bytes()), "application/json");
    let r = mcp(json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}), &auth);
    assert_eq!(r.json()["result"]["serverInfo"]["name"], "web-daw");
    let r = mcp(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}), &auth);
    assert!(r.json()["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "apply"));
    assert_eq!(mcp(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &auth).status, 202);
    let r = mcp(json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "apply", "arguments": {"commands": [{"cmd": "set_project", "tempo": 101}]}}}), &auth);
    assert_eq!(r.json()["result"]["isError"], false, "{}", r.body);
    assert_eq!(ada.get(&format!("/api/projects/{id}/history")).json()["history"].as_array().unwrap().last().unwrap()["actor"], "bot");
    let r = send("POST", &format!("{}/mcp/{id}", env.url), None, &[("Authorization", &auth), ("Origin", "https://evil.example")], Some(b"{}"), "application/json");
    assert_eq!(r.status, 403);

    // a new token replaces the old one at once
    let fresh = ada.post(&format!("/api/projects/{id}/agent-token"), json!({})).json()["token"].as_str().unwrap().to_string();
    assert_ne!(fresh, token);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/state", env.url), None, &[("Authorization", &auth)], None, "").status, 401);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/state?token={fresh}", env.url), None, &[], None, "").status, 200);
}

// --------------------------------------------------------------------- samples

#[test]
fn sample_libraries() {
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    let alan = env.sign_in("alan@example.com");
    let file = wav(0.5);
    let r = ada.bytes("/api/samples?name=Kick%2001.wav", &file);
    assert_eq!(r.status, 201, "{}", r.body);
    let s = r.json();
    assert_eq!(s["name"], "Kick 01");
    assert_eq!(s["channels"], 2);
    assert_eq!(s["sample_rate"], 48000);
    assert!((s["seconds"].as_f64().unwrap() - 0.5).abs() < 0.01);
    assert_eq!(s["bytes"], file.len());
    let sid = s["id"].as_str().unwrap().to_string();
    assert_eq!(ada.bytes("/api/samples?name=notes.txt", b"hello").status, 400);
    // a missing name is refused before the body is read; send a small one, or the client may
    // still be writing when the server answers and closes (a broken pipe instead of the 400)
    assert_eq!(ada.bytes("/api/samples", b"RIFF").status, 400, "a name is required");
    ada.bytes("/api/samples?name=snare.wav", &wav(0.1));
    let list = ada.get("/api/samples").json();
    assert_eq!(list.as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect::<Vec<_>>(), ["snare", "Kick 01"]);

    // each library is its owner's
    assert_eq!(alan.get("/api/samples").json(), json!([]));
    assert_eq!(alan.get(&format!("/api/samples/{sid}/audio")).status, 404);
    assert_eq!(alan.patch(&format!("/api/samples/{sid}"), json!({"name": "mine"})).status, 404);
    assert_eq!(alan.delete(&format!("/api/samples/{sid}")).status, 404);

    let audio = send("GET", &format!("{}/api/samples/{sid}/audio", env.url), ada.cookie.as_deref(), &[], None, "");
    assert_eq!(audio.header("content-type"), Some("audio/wav"));
    let peaks = ada.get(&format!("/api/samples/{sid}/peaks")).json();
    assert!(peaks["peaks"].as_array().unwrap().len() > 100 && peaks["seconds"].as_f64().unwrap() > 0.4);
    assert_eq!(ada.patch(&format!("/api/samples/{sid}"), json!({"name": "Big Kick"})).json()["name"], "Big Kick");
    assert_eq!(ada.patch(&format!("/api/samples/{sid}"), json!({"name": " "})).status, 400);

    // used in a project: copied into it, under a unique name
    let pid = new_project(&ada, "With samples");
    let p1 = ada.post(&format!("/api/projects/{pid}/library"), json!({"sample_id": sid})).json();
    assert_eq!(p1["path"], "samples/Big_Kick.wav");
    let p2 = ada.post(&format!("/api/projects/{pid}/library"), json!({"sample_id": sid})).json();
    assert_eq!(p2["path"], "samples/Big_Kick-2.wav");
    assert!(env.data.join("projects").join(&pid).join("samples/Big_Kick.wav").exists());
    assert_eq!(ada.post(&format!("/api/projects/{pid}/library"), json!({"sample_id": "nope"})).status, 404);
    assert_eq!(alan.post(&format!("/api/projects/{pid}/library"), json!({"sample_id": sid})).status, 404);
    // the project's copy stays when the library's is deleted
    assert_eq!(ada.delete(&format!("/api/samples/{sid}")).status, 204);
    assert_eq!(ada.get(&format!("/api/samples/{sid}/peaks")).status, 404);
    assert_eq!(ada.get(&format!("/api/projects/{pid}/peaks?path=samples/Big_Kick.wav")).status, 200);
}

// ------------------------------------------------------------------------ song

#[test]
fn song_endpoints() {
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let id = new_project(&ada, "Song");
    let base = format!("/api/projects/{id}");

    let state = ada.get(&format!("{base}/state")).json();
    assert_eq!(state["can_undo"], false);
    assert_eq!(state["transport"]["playing"], false);
    let r = ada.post(&format!("{base}/commands"), json!({"commands": [{"cmd": "add_track", "name": "Lead", "preset": "saw_bass"}], "label": "add a lead"}));
    assert_eq!(r.status, 200, "{}", r.body);
    assert!(r.json()["revision"].as_i64().unwrap() >= 1);
    let dry = ada.post(&format!("{base}/commands"), json!({"commands": [{"cmd": "set_project", "tempo": 140}], "dry_run": true})).json();
    assert_eq!(dry["dry_run"], true);
    let bad = ada.post(&format!("{base}/commands"), json!({"commands": [{"cmd": "no_such_command"}]}));
    assert_eq!(bad.status, 400);
    assert!(bad.json()["error"].as_str().unwrap().len() > 5);
    assert_eq!(ada.post(&format!("{base}/commands"), json!({"commands": [{"cmd": "set_project", "tempo": 90}], "expected_revision": 0})).status, 400);
    // edits are labelled with the person's name
    let h = ada.get(&format!("{base}/history")).json();
    assert_eq!(h["history"].as_array().unwrap().last().unwrap()["actor"], "Ada Lovelace");
    assert_eq!(h["can_undo"], true);
    assert!(ada.post(&format!("{base}/undo"), json!({})).json()["text"].as_str().unwrap().contains("add a lead"));
    assert_eq!(ada.post(&format!("{base}/undo"), json!({})).status, 400, "nothing left");
    assert!(ada.post(&format!("{base}/redo"), json!({})).json()["text"].as_str().unwrap().contains("add a lead"));
    let s = send("GET", &format!("{}{base}/summary", env.url), ada.cookie.as_deref(), &[], None, "");
    assert!(s.header("content-type").unwrap().starts_with("text/plain") && s.body.contains("track lead"), "{:?} {}", s.header("content-type"), s.body);
    assert!(ada.get(&format!("{base}/read?id=lead")).body.contains("lead"));

    // transport
    assert_eq!(ada.post(&format!("{base}/transport"), json!({"action": "play"})).status, 200);
    assert_eq!(ada.post(&format!("{base}/transport"), json!({"action": "loop", "from": 0, "to": 4})).status, 200);
    assert_eq!(ada.post(&format!("{base}/transport"), json!({"action": "panic"})).json()["text"], "all sound stopped");
    assert_eq!(ada.post(&format!("{base}/transport"), json!({"action": "stop"})).status, 200);
    assert_eq!(ada.post(&format!("{base}/transport"), json!({"action": "dance"})).status, 400);
    assert_eq!(ada.post(&format!("{base}/note"), json!({"track": "lead", "pitch": 60})).status, 200);
    assert_eq!(ada.post(&format!("{base}/note"), json!({"track": "lead", "pitch": 300})).status, 400);

    // audio files
    let up = ada.bytes(&format!("{base}/upload?name=take%201.wav"), &wav(0.2));
    assert_eq!(up.json()["path"], "audio/take_1.wav");
    assert_eq!(ada.bytes(&format!("{base}/upload?name=x.mp3"), b"ID3").status, 400);
    assert_eq!(ada.bytes(&format!("{base}/upload?name=x.wav"), b"nope").status, 400);
    assert!(ada.get(&format!("{base}/peaks?path=audio/take_1.wav")).json()["seconds"].as_f64().unwrap() > 0.1);
    assert_eq!(ada.get(&format!("{base}/peaks?path=audio/missing.wav")).status, 404);
    assert_eq!(ada.get(&format!("{base}/peaks?path=../../daw.sqlite")).status, 400);
    assert_eq!(ada.get(&format!("{base}/renders/none.wav")).status, 404);
    let png = send("GET", &format!("{}{base}/image", env.url), ada.cookie.as_deref(), &[], None, "");
    assert_eq!(png.header("content-type"), Some("image/png"), "{}", png.body);
    assert_eq!(ada.get(&format!("{base}/image?kind=nope")).status, 400);
    let analysis = ada.post(&format!("{base}/analyze"), json!({}));
    assert_eq!(analysis.status, 200, "{}", analysis.body);

    // comments go to the webhook; its receiver reacts with the key it was given
    let received: Arc<Mutex<Vec<Value>>> = Arc::default();
    let hook = {
        let received = received.clone();
        env.rt.block_on(async move {
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/hook", l.local_addr().unwrap());
            let app = axum::Router::new().route("/hook", axum::routing::post(move |axum::Json(v): axum::Json<Value>| {
                let received = received.clone();
                async move {
                    received.lock().unwrap().push(v);
                    "ok"
                }
            }));
            tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
            url
        })
    };
    assert_eq!(ada.get(&format!("{base}/webhook")).json()["url"], Value::Null);
    assert_eq!(ada.post(&format!("{base}/comments"), json!({"text": "too loud"})).status, 400, "no webhook yet");
    assert_eq!(ada.post(&format!("{base}/webhook"), json!({"url": "ftp://x"})).status, 400);
    assert_eq!(ada.post(&format!("{base}/webhook"), json!({"url": hook})).json()["url"], hook);
    let r = ada.post(&format!("{base}/comments"), json!({"text": "too loud", "target": {"kind": "track", "track": "lead"}}));
    assert_eq!(r.status, 200, "{}", r.body);
    let cid = r.json()["id"].as_str().unwrap().to_string();
    let payload = received.lock().unwrap()[0].clone();
    assert_eq!(payload["author"], "Ada Lovelace");
    assert_eq!(payload["project"]["id"], id.as_str());
    let react_url = payload["reaction"]["url"].as_str().unwrap().to_string();
    assert_eq!(react_url, format!("{}/hooks/projects/{id}/comments/{cid}/reaction", env.url));
    let key = payload["reaction"]["key"].as_str().unwrap();
    let wrong = send("POST", &react_url, None, &[], Some(json!({"reaction": "eyes", "key": "nope"}).to_string().as_bytes()), "application/json");
    assert_eq!(wrong.status, 403);
    let ok = send("POST", &react_url, None, &[], Some(json!({"reaction": "eyes", "key": key, "actor": "claude"}).to_string().as_bytes()), "application/json");
    assert_eq!(ok.json()["reaction"]["by"], "claude");
    assert_eq!(send("POST", &format!("{}/hooks/projects/nope/comments/{cid}/reaction", env.url), None, &[], Some(json!({"reaction": "eyes", "key": key}).to_string().as_bytes()), "application/json").status, 403);
    let r = ada.post(&format!("{base}/comments/{cid}/reaction"), json!({"reaction": "cleared"}));
    assert_eq!(r.json()["reaction"]["by"], "Ada Lovelace");
    assert_eq!(ada.post(&format!("{base}/comments/{cid}/reaction"), json!({"reaction": "nope"})).status, 400);
    assert_eq!(ada.post(&format!("{base}/comments/unknown/reaction"), json!({"reaction": "eyes"})).status, 404);
    let list = ada.get(&format!("{base}/comments")).json();
    assert_eq!(list["comments"][0]["reaction"]["reaction"], "cleared");
    assert!(list["comments"][0].get("key").is_none(), "the key is the receiver's alone");
}

#[test]
fn websocket_per_project() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    let id = new_project(&ada, "Live");
    let ws_url = format!("{}/api/projects/{id}/ws", env.url.replace("http://", "ws://"));
    let cookie = ada.cookie.clone().unwrap();
    let base = env.url.clone();
    env.rt.block_on(async move {
        // nobody: refused
        assert!(tokio_tungstenite::connect_async(ws_url.as_str()).await.is_err());
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut().insert("Cookie", cookie.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let hello: Value = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
            m => panic!("{m:?}"),
        };
        assert_eq!(hello["type"], "hello");
        ws.send(Message::Text(json!({"type": "audio", "on": true}).to_string().into())).await.unwrap();
        // an edit made elsewhere arrives as an event
        let cookie2 = cookie.clone();
        tokio::task::spawn_blocking(move || send("POST", &format!("{base}/api/projects/{id}/transport"), Some(&cookie2), &[], Some(br#"{"action":"play"}"#), "application/json")).await.unwrap();
        let mut saw = false;
        for _ in 0..200 {
            match tokio::time::timeout(Duration::from_secs(5), ws.next()).await {
                Ok(Some(Ok(Message::Text(t)))) => {
                    let v: Value = serde_json::from_str(t.as_str()).unwrap();
                    if v["type"] == "transport" && v["playing"] == true {
                        saw = true;
                        break;
                    }
                }
                Ok(Some(Ok(_))) => {}
                _ => break,
            }
        }
        assert!(saw, "a transport event while playing");
    });
}

// ----------------------------------------------------------------- the rest

#[test]
fn web_ui_docs_and_routing() {
    let env = start(vec![]);
    let anon = env.anon();
    assert!(anon.get("/").body.contains("Web DAW app"));
    // links into the app load the app
    let deep = anon.get("/p/abc123");
    assert_eq!(deep.status, 200);
    assert!(deep.body.contains("Web DAW app"));
    assert_eq!(deep.header("cache-control"), Some("no-cache"));
    // what a CDN in front may keep: the hashed build files for good, nobody's data at all
    let asset = anon.get("/assets/main-abc123.js");
    assert_eq!(asset.header("cache-control"), Some("public, max-age=31536000, immutable"));
    let missing = anon.get("/assets/main-gone.js");
    assert!(missing.body.contains("Web DAW app"));
    assert_eq!(missing.header("cache-control"), Some("no-cache"), "the app's page is not kept under an asset's name");
    assert_eq!(anon.get("/api/devices").header("cache-control"), Some("private, no-cache"));
    assert_eq!(anon.get("/api/me").header("cache-control"), Some("private, no-cache"));
    // the API reference is its own page
    assert!(anon.get("/docs/api/").body.contains("API reference"));
    let r = anon.get("/docs/api");
    assert!((300..400).contains(&r.status), "{}", r.status);
    assert!(r.header("location").unwrap().ends_with("/docs/api/"));
    // the spec, readable by other tools
    let spec = anon.get("/openapi.json");
    assert_eq!(spec.header("content-type"), Some("application/json"));
    assert_eq!(spec.header("access-control-allow-origin"), Some("*"));
    assert_eq!(spec.json()["info"]["title"], "Web DAW");
    let llms = anon.get("/llms.txt").body;
    assert!(llms.contains("/docs/api/") && llms.contains("/mcp/<id>"));
    assert!(anon.get("/api/describe?topic=overview").body.len() > 100);
    assert!(anon.get("/api/devices").json()["devices"].as_array().unwrap().len() > 5);
    // an API path that does not exist is an API error, not the app
    let r = anon.get("/api/nothing/here");
    assert_eq!(r.status, 404);
    assert!(r.json()["error"].as_str().unwrap().contains("no such endpoint"));
    assert_eq!(anon.post("/mcp/x/y", json!({})).status, 404);
}

#[test]
fn every_operation_is_routed() {
    let env = start(vec![]);
    for op in OPERATIONS {
        let mut path = op.path.to_string();
        while let Some(a) = path.find('{') {
            let b = path[a..].find('}').unwrap() + a;
            path.replace_range(a..=b, "x");
        }
        let body = if matches!(op.method, "POST" | "PATCH" | "PUT") { Some(&b"{}"[..]) } else { None };
        let r = send(op.method, &format!("{}{path}", env.url), None, &[], body, "application/json");
        assert_ne!(r.status, 405, "{} {} is not routed", op.method, op.path);
        assert!(!r.body.contains("no such endpoint"), "{} {} fell through to the catch-all", op.method, op.path);
        if !op.schemes.is_empty() {
            assert_eq!(r.status, 401, "{} {} answered {} without credentials", op.method, op.path, r.status);
        }
    }
}

#[test]
fn importing_an_existing_project() {
    let src = std::env::temp_dir().join(format!("daw-src-{}", daw::db::new_id(8)));
    std::fs::create_dir_all(&src).unwrap();
    let mut song = daw::model::Project::new("Old Song");
    song.tempo = 123.0;
    std::fs::write(src.join("project.json"), serde_json::to_string(&song).unwrap()).unwrap();
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com")]);
    let id = web::import_project(&env.data, &src, "Ada@Example.com", None).unwrap();
    assert!(web::import_project(&env.data, &src, "not-an-email", None).is_err());
    // Ada's first sign-in finds it
    let ada = env.sign_in("ada@example.com");
    let list = ada.get("/api/projects").json();
    assert_eq!(list[0]["id"], id.as_str());
    assert_eq!(list[0]["name"], "Old Song");
    assert_eq!(list[0]["tempo"], 123.0);
    assert_eq!(list[0]["role"], "owner");
}

#[test]
fn idle_projects_close_and_reopen() {
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    let id = new_project(&ada, "Sleepy");
    let hub = &env._server.hub;
    assert!(!hub.is_open(&id), "listing and creating do not load the song");
    ada.get(&format!("/api/projects/{id}/state"));
    assert!(hub.is_open(&id));
    // a connected client keeps it open
    let app = hub.peek(&id).unwrap();
    app.clients.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    assert!(hub.close_idle(Duration::ZERO).is_empty());
    app.clients.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(hub.close_idle(Duration::ZERO), vec![id.clone()]);
    assert!(!hub.is_open(&id));
    // and the next request opens it again, with the song as it was saved
    ada.post(&format!("/api/projects/{id}/commands"), json!({"commands": [{"cmd": "set_project", "tempo": 97}]}));
    hub.close_idle(Duration::ZERO);
    assert_eq!(ada.get(&format!("/api/projects/{id}/state")).json()["project"]["tempo"], 97.0);
    assert_eq!(ada.get(&format!("/api/projects/{id}")).json()["tempo"], 97.0);
}

// ----------------------------------------------------------------------- admin

/// A request to the admin API with `token` (None: no credentials).
fn admin(env: &Env, method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> Resp {
    let auth = token.map(|t| format!("Bearer {t}"));
    let headers: Vec<(&str, &str)> = auth.as_deref().map(|a| vec![("Authorization", a)]).unwrap_or_default();
    let body = body.map(|b| b.to_string());
    send(method, &format!("{}{path}", env.url), None, &headers, body.as_deref().map(str::as_bytes), "application/json")
}

/// Wait for the server to close a WebSocket; returns the close code.
async fn closed_with<S>(ws: &mut S) -> Option<u16>
where
    S: futures_util::Stream<Item = Result<tokio_tungstenite::tungstenite::Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    use futures_util::StreamExt;
    use tokio_tungstenite::tungstenite::Message;
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next()).await {
            Ok(Some(Ok(Message::Close(frame)))) => return frame.map(|f| u16::from(f.code)),
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(_))) | Ok(None) => return None,
            Err(_) => panic!("the server did not close the connection"),
        }
    }
}

#[test]
fn the_admin_api_needs_its_token() {
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    for (method, path) in [("GET", "/api/admin/stats"), ("GET", "/api/admin/users"), ("POST", "/api/admin/users/x/ban")] {
        assert_eq!(admin(&env, method, path, None, None).status, 401, "{method} {path}");
        assert_eq!(admin(&env, method, path, Some("wrong"), None).status, 401, "{method} {path}");
        // a session or an agent token is not an admin token
        assert_eq!(send(method, &format!("{}{path}", env.url), ada.cookie.as_deref(), &[], None, "").status, 401);
    }
    let id = new_project(&ada, "Mine");
    let agent_token = ada.get(&format!("/api/projects/{id}/agent-token")).json()["token"].as_str().unwrap().to_string();
    assert_eq!(admin(&env, "GET", "/api/admin/users", Some(&agent_token), None).status, 401);
    // and the admin token opens nothing else
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/state", env.url), None, &[("Authorization", &format!("Bearer {ADMIN_TOKEN}"))], None, "").status, 401);
    assert_eq!(admin(&env, "GET", "/api/admin/stats", Some(ADMIN_TOKEN), None).status, 200);
    // too short a token is refused at start
    let short = Server::open(Config { data: env.data.join("other"), web: web_dir(), public_url: env.url.clone(), oauth: None, admin_token: Some("short".into()) });
    assert!(short.err().unwrap().to_string().contains("at least 32"));
}

#[test]
fn admins_see_users_and_projects() {
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com"), FakeUser::new("Bob", "bob@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let bob = env.sign_in("bob@example.com");
    let id = new_project(&ada, "Shared");
    new_project(&ada, "Solo");
    assert_eq!(ada.post(&format!("/api/projects/{id}/members"), json!({"email": "bob@example.com"})).status, 201);
    assert_eq!(bob.bytes("/api/samples?name=kick.wav", &wav(0.1)).status, 201);
    ada.post(&format!("/api/projects/{id}/commands"), json!({"commands": [{"cmd": "set_project", "tempo": 99}]}));
    let t = Some(ADMIN_TOKEN);

    let stats = admin(&env, "GET", "/api/admin/stats", t, None).json();
    assert_eq!((stats["users"].as_i64(), stats["projects"].as_i64(), stats["banned_users"].as_i64()), (Some(2), Some(2), Some(0)));
    assert_eq!(stats["active_users_7d"], 2);
    assert_eq!(stats["open_projects"], 1);
    assert!(stats["samples_bytes"].as_i64().unwrap() > 1000);

    let list = admin(&env, "GET", "/api/admin/users", t, None).json();
    assert_eq!(list["total"], 2);
    let row = |email: &str| list["users"].as_array().unwrap().iter().find(|u| u["email"] == email).unwrap().clone();
    assert_eq!((row("ada@example.com")["projects_owned"].as_i64(), row("ada@example.com")["projects_shared"].as_i64()), (Some(2), Some(0)));
    assert_eq!((row("bob@example.com")["projects_owned"].as_i64(), row("bob@example.com")["projects_shared"].as_i64(), row("bob@example.com")["samples"].as_i64()), (Some(0), Some(1), Some(1)));
    assert_eq!(row("bob@example.com")["banned"], false);
    assert!(row("bob@example.com")["last_seen"].as_i64().is_some());
    let found = admin(&env, "GET", "/api/admin/users?q=LOVE&limit=10", t, None).json();
    assert_eq!((found["total"].as_i64(), found["users"][0]["email"].as_str()), (Some(1), Some("ada@example.com")));
    let paged = admin(&env, "GET", "/api/admin/users?offset=1&limit=1", t, None).json();
    assert_eq!((paged["total"].as_i64(), paged["users"].as_array().unwrap().len()), (Some(2), 1));

    let bob_id = row("bob@example.com")["id"].as_str().unwrap().to_string();
    let detail = admin(&env, "GET", &format!("/api/admin/users/{bob_id}"), t, None).json();
    assert_eq!(detail["user"]["email"], "bob@example.com");
    assert_eq!(detail["projects"].as_array().unwrap().len(), 1);
    assert_eq!((detail["projects"][0]["id"].as_str(), detail["projects"][0]["role"].as_str()), (Some(id.as_str()), Some("editor")));
    assert_eq!(admin(&env, "GET", "/api/admin/users/nobody", t, None).status, 404);

    let projects = admin(&env, "GET", "/api/admin/projects", t, None).json();
    assert_eq!(projects["total"], 2);
    let shared = projects["projects"].as_array().unwrap().iter().find(|p| p["id"] == id.as_str()).unwrap();
    assert_eq!((shared["members"].as_i64(), shared["owner"]["email"].as_str(), shared["open"].as_bool()), (Some(2), Some("ada@example.com"), Some(true)));
    assert!(shared["bytes"].as_i64().unwrap() > 0, "{shared}");
    assert_eq!(admin(&env, "GET", "/api/admin/projects?q=solo", t, None).json()["projects"][0]["name"], "Solo");
}

#[test]
fn banning_a_user() {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com"), FakeUser::new("Bob", "bob@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let bob = env.sign_in("bob@example.com");
    let bob_web = env.sign_in("bob@example.com"); // a second browser
    let shared = new_project(&ada, "Shared");
    let bobs = new_project(&bob, "Bob's own");
    assert_eq!(ada.post(&format!("/api/projects/{shared}/members"), json!({"email": "bob@example.com"})).status, 201);
    // Bob kept the agent tokens of both projects
    let token_of = |c: &Client, p: &str| c.get(&format!("/api/projects/{p}/agent-token")).json()["token"].as_str().unwrap().to_string();
    let (shared_token, own_token) = (token_of(&bob, &shared), token_of(&bob, &bobs));
    let bob_id = bob.get("/api/me").json()["id"].as_str().unwrap().to_string();
    let t = Some(ADMIN_TOKEN);

    // live connections: Bob in the browser, Bob's agent, and Ada
    let ws_url = |p: &str| format!("{}/api/projects/{p}/ws", env.url.replace("http://", "ws://"));
    let with_cookie = |url: String, cookie: &str| {
        let mut req = url.into_client_request().unwrap();
        req.headers_mut().insert("Cookie", cookie.parse().unwrap());
        req
    };
    let (bob_req, ada_req) = (with_cookie(ws_url(&shared), bob.cookie.as_deref().unwrap()), with_cookie(ws_url(&shared), ada.cookie.as_deref().unwrap()));
    let agent_url = format!("{}?token={shared_token}", ws_url(&shared));
    let (mut bob_ws, mut agent_ws, mut ada_ws) = env.rt.block_on(async {
        let (b, _) = tokio_tungstenite::connect_async(bob_req).await.unwrap();
        let (g, _) = tokio_tungstenite::connect_async(agent_url.as_str()).await.unwrap();
        let (a, _) = tokio_tungstenite::connect_async(ada_req).await.unwrap();
        (b, g, a)
    });

    let r = admin(&env, "POST", &format!("/api/admin/users/{bob_id}/ban"), t, Some(json!({"reason": "spam", "by": "root@example.com"})));
    assert_eq!(r.status, 200, "{}", r.body);
    let u = r.json();
    assert_eq!((u["banned"].as_bool(), u["ban_reason"].as_str(), u["banned_by"].as_str()), (Some(true), Some("spam"), Some("root@example.com")));
    assert!(u["banned_at"].as_i64().is_some());

    // every session ends, at once
    assert_eq!(bob.get("/api/me").status, 401);
    assert_eq!(bob_web.get("/api/projects").status, 401);
    // connections close: Bob's and the agents' of his projects; Ada's stays
    env.rt.block_on(async {
        assert_eq!(closed_with(&mut bob_ws).await, Some(4401));
        assert_eq!(closed_with(&mut agent_ws).await, Some(4401));
        use futures_util::StreamExt;
        let quiet = tokio::time::timeout(Duration::from_millis(500), async {
            loop {
                match ada_ws.next().await {
                    Some(Ok(tokio_tungstenite::tungstenite::Message::Close(_))) | None | Some(Err(_)) => return,
                    _ => {}
                }
            }
        })
        .await;
        assert!(quiet.is_err(), "Ada's connection was closed too");
    });
    // the agent tokens he knew no longer work
    for (p, tok) in [(&shared, &shared_token), (&bobs, &own_token)] {
        assert_eq!(send("GET", &format!("{}/api/projects/{p}/state?token={tok}", env.url), None, &[], None, "").status, 401);
    }
    // Ada keeps working on the shared project, with its new token
    assert_eq!(ada.get(&format!("/api/projects/{shared}/state")).status, 200);
    let fresh = token_of(&ada, &shared);
    assert_ne!(fresh, shared_token);
    assert_eq!(send("GET", &format!("{}/api/projects/{shared}/state?token={fresh}", env.url), None, &[], None, "").status, 200);

    // signing in again is refused
    let (consent, oauth) = env.begin("/");
    let back = env.choose(&consent, "bob@example.com", None);
    let r = send("GET", back.header("location").unwrap(), Some(&oauth), &[], None, "");
    assert_eq!(r.status, 302);
    assert!(r.header("location").unwrap().starts_with("/?auth_error="), "{:?}", r.header("location"));
    assert!(daw::auth::decode(r.header("location").unwrap()).contains("suspended"));
    assert!(r.cookie("daw_session").is_none());

    // the admin sees it
    assert_eq!(admin(&env, "GET", "/api/admin/stats", t, None).json()["banned_users"], 1);
    let banned = admin(&env, "GET", "/api/admin/users?banned=true", t, None).json();
    assert_eq!((banned["total"].as_i64(), banned["users"][0]["id"].as_str()), (Some(1), Some(bob_id.as_str())));
    assert_eq!(admin(&env, "GET", "/api/admin/users?banned=false", t, None).json()["users"][0]["email"], "ada@example.com");
    let own = admin(&env, "GET", "/api/admin/projects?q=bob", t, None).json();
    assert_eq!(own["projects"][0]["owner_banned"], true);
    // a banned user is not handed projects
    let r = admin(&env, "POST", &format!("/api/admin/projects/{shared}/transfer"), t, Some(json!({"to": "bob@example.com"})));
    assert_eq!(r.status, 400, "{}", r.body);
    assert_eq!(admin(&env, "POST", "/api/admin/users/nobody/ban", t, None).status, 404);

    // lifting the ban
    let r = admin(&env, "POST", &format!("/api/admin/users/{bob_id}/unban"), t, None);
    assert_eq!((r.status, r.json()["banned"].as_bool()), (200, Some(false)));
    let bob = env.sign_in("bob@example.com");
    assert_eq!(bob.get("/api/projects").json().as_array().unwrap().len(), 2);
    assert_eq!(admin(&env, "POST", "/api/admin/users/nobody/unban", t, None).status, 404);
}

#[test]
fn banning_without_replacing_agent_tokens() {
    let env = start(vec![FakeUser::new("Bob", "bob@example.com")]);
    let bob = env.sign_in("bob@example.com");
    let id = new_project(&bob, "Keep");
    let token = bob.get(&format!("/api/projects/{id}/agent-token")).json()["token"].as_str().unwrap().to_string();
    let bob_id = bob.get("/api/me").json()["id"].as_str().unwrap().to_string();
    let r = admin(&env, "POST", &format!("/api/admin/users/{bob_id}/ban"), Some(ADMIN_TOKEN), Some(json!({"rotate_agent_tokens": false})));
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(bob.get("/api/me").status, 401);
    assert_eq!(send("GET", &format!("{}/api/projects/{id}/state?token={token}", env.url), None, &[], None, "").status, 200);
}

#[test]
fn admins_hand_projects_over() {
    let env = start(vec![FakeUser::new("Ada Lovelace", "ada@example.com"), FakeUser::new("Carol", "carol@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let carol = env.sign_in("carol@example.com");
    let id = new_project(&ada, "Orphan");
    let t = Some(ADMIN_TOKEN);
    let transfer = |to: &str| admin(&env, "POST", &format!("/api/admin/projects/{id}/transfer"), t, Some(json!({"to": to})));
    assert_eq!(transfer("nobody@example.com").status, 400);
    assert_eq!(transfer("not-an-id").status, 400);
    assert_eq!(admin(&env, "POST", "/api/admin/projects/nope/transfer", t, Some(json!({"to": "carol@example.com"}))).status, 404);
    // Carol was not a contributor: she becomes the owner, Ada an editor
    let r = transfer("Carol@Example.com");
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["owner"]["email"], "carol@example.com");
    assert_eq!(carol.get(&format!("/api/projects/{id}")).json()["role"], "owner");
    assert_eq!(ada.get(&format!("/api/projects/{id}")).json()["role"], "editor");
    // by id, back to Ada; to the owner: nothing changes
    let ada_id = ada.get("/api/me").json()["id"].as_str().unwrap().to_string();
    assert_eq!(transfer(&ada_id).json()["owner"]["email"], "ada@example.com");
    assert_eq!(transfer(&ada_id).json()["members"], 2);
}
