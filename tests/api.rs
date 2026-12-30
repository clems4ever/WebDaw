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
        let server = Server::open(Config { data: data.clone(), web: web_dir(), public_url: url.clone(), oauth: Some(oauth) }).unwrap();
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
        let server = Server::open(Config { data, web: web_dir(), public_url: url.clone(), oauth: None }).unwrap();
        tokio::spawn(async move { axum::serve(l, web::router(server)).await.unwrap() });
        url
    });
    assert_eq!(send("GET", &format!("{url}/auth/config"), None, &[], None, "").body, r#"{"google":false}"#);
    assert_eq!(send("GET", &format!("{url}/auth/google/login"), None, &[], None, "").status, 404);
    let r = send("GET", &format!("{url}/auth/google/callback?code=x&state=y"), None, &[], None, "");
    assert!(r.header("location").unwrap().starts_with("/?auth_error="));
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
    // the server makes no sound: with no editor open, nothing can render (see the_browser_makes_the_sound)
    let analysis = ada.post(&format!("{base}/analyze"), json!({}));
    assert_eq!(analysis.status, 400, "{}", analysis.body);
    assert!(analysis.body.contains("no one has this project open"), "{}", analysis.body);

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
    let answer = |reply: &str| send("POST", &react_url, None, &[], Some(json!({"reaction":"eyes", "key":key, "actor":"claude", "reply":reply}).to_string().as_bytes()), "application/json");
    assert_eq!(answer(&"a".repeat(4001)).status, 400);
    let ok = answer("  Which vocal take?  ");
    assert_eq!(ok.json()["reply"]["text"], "Which vocal take?");
    assert!(ok.json().get("key").is_none());
    assert_eq!(ok.json()["reaction"]["by"], "claude");
    assert_eq!(send("POST", &format!("{}/hooks/projects/nope/comments/{cid}/reaction", env.url), None, &[], Some(json!({"reaction": "eyes", "key": key}).to_string().as_bytes()), "application/json").status, 403);
    let r = ada.post(&format!("{base}/comments/{cid}/reaction"), json!({"reaction": "cleared"}));
    assert_eq!(r.json()["reaction"]["by"], "Ada Lovelace");
    assert_eq!(ada.post(&format!("{base}/comments/{cid}/reaction"), json!({"reaction": "nope"})).status, 400);
    assert_eq!(ada.post(&format!("{base}/comments/unknown/reaction"), json!({"reaction": "eyes"})).status, 404);
    let list = ada.get(&format!("{base}/comments")).json();
    assert_eq!(list["comments"][0]["reaction"]["reaction"], "cleared");
    assert_eq!(list["comments"][0]["reply"]["text"], "Which vocal take?");
    assert_eq!(list["comments"][0]["reply"]["by"], "claude");
    assert!(list["comments"][0].get("key").is_none(), "the key is the receiver's alone");

    // a reply is shown under the comment; a comment carries a checkpoint the song can go back to
    let tracks = |c: &Client| c.get(&format!("{base}/state")).json()["project"]["tracks"].as_array().unwrap().len();
    let before = tracks(&ada);
    let r = ada.post(&format!("{base}/comments"), json!({"text": "add two pads, please"}));
    let cid = r.json()["id"].as_str().unwrap().to_string();
    let payload = received.lock().unwrap().last().unwrap().clone();
    let (react_url, key) = (payload["reaction"]["url"].as_str().unwrap().to_string(), payload["reaction"]["key"].as_str().unwrap().to_string());
    let keyed = |body: Value| send("POST", &react_url, None, &[], Some(body.to_string().as_bytes()), "application/json");
    assert_eq!(ada.post(&format!("{base}/comments/{cid}/revert"), json!({})).status, 400, "nothing has changed yet");
    assert_eq!(ada.post(&format!("{base}/commands"), json!({"commands": [{"cmd": "add_track", "name": "Pad 1"}, {"cmd": "add_track", "name": "Pad 2"}], "actor": "claude"})).status, 200);
    assert_eq!(tracks(&ada), before + 2);
    assert_eq!(keyed(json!({"reaction": "cleared", "key": key, "actor": "claude", "reply": "x".repeat(4001)})).status, 400);
    let done = keyed(json!({"reaction": "cleared", "key": key, "actor": "claude", "reply": "  Added Pad 1 and Pad 2.  "}));
    assert_eq!(done.json()["reply"], json!({"text": "Added Pad 1 and Pad 2.", "by": "claude", "time": done.json()["reply"]["time"]}));
    let c = ada.get(&format!("{base}/comments")).json()["comments"].as_array().unwrap().iter().find(|c| c["id"] == cid.as_str()).unwrap().clone();
    assert_eq!((c["checkpoint"].clone(), c["reply"]["text"].clone(), c["reverted"].clone()), (json!(true), json!("Added Pad 1 and Pad 2."), Value::Null));
    let r = ada.post(&format!("{base}/comments/{cid}/revert"), json!({}));
    assert_eq!(r.status, 200, "{}", r.body);
    assert_eq!(r.json()["reverted"]["by"], "Ada Lovelace");
    assert_eq!(tracks(&ada), before, "back to the state the comment was made on");
    let history = ada.get(&format!("{base}/history")).json();
    assert!(history["history"].as_array().unwrap().last().unwrap()["label"].as_str().unwrap().starts_with("revert to before the comment"));
    // the revert is one step: undo brings the agent's work back
    assert_eq!(ada.post(&format!("{base}/undo"), json!({})).status, 200);
    assert_eq!(tracks(&ada), before + 2);
    assert_eq!(ada.post(&format!("{base}/comments/unknown/revert"), json!({})).status, 404);
    // a comment from before checkpoints were kept cannot be reverted
    let old = list["comments"][0]["id"].as_str().unwrap();
    std::fs::remove_file(env.data.join("projects").join(&id).join(".checkpoints").join(format!("{old}.json"))).unwrap();
    assert_eq!(ada.post(&format!("{base}/comments/{old}/revert"), json!({})).status, 404);
}

#[test]
fn mix_branches_belong_to_one_project_and_callbacks_can_only_propose() {
    let env = start(vec![FakeUser::new("Ada", "ada@example.com"), FakeUser::new("Other", "other@example.com")]);
    let ada = env.sign_in("ada@example.com");
    let other = env.sign_in("other@example.com");
    let id = new_project(&ada, "Branches");
    let base = format!("/api/projects/{id}");
    let list = format!("{base}/branches");
    let preview = format!("{base}/mix-preview");
    let rev = ada.post(&format!("{base}/commands"), json!({"commands":[
        {"cmd":"add_track","name":"Lead"},
        {"cmd":"add_clip","track":"lead","start":0,"length":8,"notes":"C4 1.1.0 1/4; E4 2.1.0 1/4"}
    ]})).json()["revision"].as_i64().unwrap();
    let spec = json!({"revision":rev,"from":0,"to":4,"tracks":["lead"],"tone":true,"melody":false,"agent":false});
    let listen = json!({"revision":rev,"mode":"sources","from":0,"to":4});
    assert_eq!(other.get(&list).status, 404);
    assert_eq!(other.post(&list, spec.clone()).status, 404);
    // the server makes no sound: auditions are rendered by the browser's engine (daw::monitor)
    assert_ne!(ada.post(&preview, listen).status, 200);
    let local = ada.post(&list, spec.clone()).json();
    let local_id = local["id"].as_str().unwrap();
    assert_eq!(local["takes"].as_array().unwrap().len(), 4);
    // a take is a command the browser's engine can audition on the song as it is
    let song: daw::model::Project = serde_json::from_value(ada.get(&format!("{base}/state")).json()["project"].clone()).unwrap();
    let take = daw::monitor::request(&song, &json!({"revision":rev,"mode":"pcm","variation":local["takes"][0]["command"]})).unwrap();
    assert!(!take.frames.is_empty());
    assert_eq!(ada.get(&format!("{base}/state")).json()["transport"]["playing"], false);
    let mut request = spec;
    request["agent"] = json!(true);
    request["count"] = json!(2);
    assert_eq!(ada.post(&list, request.clone()).status, 400, "no webhook");
    let (tx, rx) = std::sync::mpsc::channel();
    let hook = env.rt.block_on(async move {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/hook", l.local_addr().unwrap());
        let app = axum::Router::new().route("/hook", axum::routing::post(move |axum::Json(v): axum::Json<Value>| async move {
            tx.send(v).unwrap();
            "ok"
        }));
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    });
    assert_eq!(ada.post(&format!("{base}/webhook"), json!({"url":hook})).status, 200);
    let queue = |body| {
        let group = ada.post(&list, body).json();
        assert_eq!(group["status"], "pending");
        let event = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(event["id"], group["id"]);
        assert_eq!(event["author"], "Ada");
        assert_eq!(event["project"]["id"], id);
        assert_eq!(event["event"], "mix_branch");
        event
    };
    let first = queue(request.clone());
    request["from"] = json!(4);
    request["to"] = json!(8);
    let second = queue(request);
    env._server.hub.close(&id); // callback survives release and reopening of the project
    assert!(!ada.get(&list).body.contains(first["callback"]["key"].as_str().unwrap()));
    let done = |job: &Value, key: &Value, takes: Value| {
        let url = job["callback"]["url"].as_str().unwrap();
        assert_eq!(url, format!("{}/hooks/projects/{id}/branches/{}", env.url, job["id"].as_str().unwrap()));
        send("POST", url, None, &[], Some(json!({"key":key,"takes":takes}).to_string().as_bytes()), "application/json").status
    };
    let a = &first["callback"]["key"];
    let b = &second["callback"]["key"];
    let ideas = json!([{"name":"Dark","eq":[0,1,-2]}, {"name":"Light","eq":[0,0,2]}]);
    assert_eq!(done(&second, a, ideas.clone()), 403);
    let mut injected = ideas.clone();
    injected[1]["cmd"] = json!("remove_track");
    assert_eq!(done(&second, b, injected), 400);
    assert_eq!(done(&second, b, ideas.clone()), 204);
    assert_eq!(done(&second, b, ideas.clone()), 403);
    let groups = ada.get(&list).json()["groups"].clone();
    assert_eq!(groups[1]["status"], "pending");
    assert_eq!(groups[2]["status"], "ready");
    let apply = format!("{list}/{}/apply", second["id"].as_str().unwrap());
    let choice = json!({"take":2,"expected_revision":rev});
    assert_eq!(other.post(&apply, choice.clone()).status, 404);
    assert_eq!(ada.post(&apply, json!({"take":2,"expected_revision":rev-1})).status, 409);
    assert_eq!(ada.post(&apply, choice).json()["revision"], rev + 1);
    assert_eq!(ada.get(&list).json()["groups"].as_array().unwrap().len(), 2);
    assert_eq!(ada.post(&format!("{base}/undo"), json!({})).status, 200);
    for bid in [first["id"].as_str().unwrap(), local_id] {
        assert_eq!(ada.post(&format!("{list}/{bid}/discard"), json!({})).status, 204);
    }
    assert_eq!(done(&first, a, ideas), 403);
    assert_eq!(ada.get(&list).json()["groups"], json!([]));

    // A plain comment on recorded audio is a proposal, not a mandatory EQ
    // recipe and not a live edit. Only this job's recordings can be used.
    let folder = env.data.join("projects").join(&id);
    let write = |path: &std::path::Path, level: f64| {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, daw::wav::encode(&vec![[level; 2]; 4800], 48000, daw::wav::BitDepth::F32, false)).unwrap();
    };
    write(&folder.join("audio/source.wav"), 0.1);
    let rev = ada.post(&format!("{base}/commands"), json!({"commands":[
        {"cmd":"add_track","name":"Voice","kind":"audio"},
        {"cmd":"add_audio_clip","track":"voice","start":0,"length":1,"path":"audio/source.wav","transpose":-9},
        {"cmd":"add_audio_clip","track":"voice","start":3,"length":2,"path":"audio/source.wav","name":"Edge"}
    ]})).json()["revision"].as_i64().unwrap();
    let mut request = json!({"revision":rev,"from":0,"to":4,"tracks":["voice"],"tone":false,"melody":false,"count":1,"agent":true,"text":"   "});
    assert_eq!(ada.post(&list, request.clone()).status, 400);
    request["text"] = json!("Replace the voice using the opening vocals as a reference");
    request["agent"] = json!(false);
    assert_eq!(ada.post(&list, request.clone()).status, 400);
    request["agent"] = json!(true);
    let job = queue(request.clone());
    assert_eq!(job["text"], request["text"]);
    assert_eq!(job["sources"][0]["clips"][0]["id"], "voice/source");
    let key = &job["callback"]["key"];
    let bid = job["id"].as_str().unwrap();
    let path = format!("audio/branches/{bid}/take.wav");
    let submit = |change:Value| done(&job, key, json!([{"name":"Fresh recording","clips":[change]}]));
    assert_eq!(submit(json!({"clip":"voice/source","path":"audio/source.wav"})), 400);
    assert_eq!(submit(json!({"clip":"voice/source","path":"audio/branches/another/take.wav"})), 400);
    assert_eq!(submit(json!({"clip":"voice/edge","gain_db":1})), 400);
    assert_eq!(submit(json!({"clip":"voice/source","cmd":"remove_track"})), 400);
    assert_eq!(submit(json!({"clip":"voice/source","path":path})), 400);
    write(&folder.join(&path), 0.3);
    assert_eq!(submit(json!({"clip":"voice/source","path":path})), 204);
    let command = ada.get(&list).json()["groups"][0]["takes"][0]["command"].clone();
    assert_eq!(command["tone"], false);
    assert!(command["idea"].get("eq").is_none());
    let song: daw::model::Project = serde_json::from_value(ada.get(&format!("{base}/state")).json()["project"].clone()).unwrap();
    assert!(daw::monitor::request(&song, &json!({"mode":"pcm","revision":rev,"variation":command})).is_ok());
    let audio = || ada.get(&format!("{base}/state")).json()["project"]["tracks"].as_array().unwrap().iter()
        .find(|t| t["id"] == "voice").unwrap()["clips"][0]["audio"].clone();
    let old = audio();
    assert_eq!(old["path"], "audio/source.wav");
    assert_eq!(ada.post(&format!("{list}/{bid}/apply"), json!({"take":1,"expected_revision":rev})).status, 200);
    assert_eq!(audio()["path"], path);
    assert_eq!(audio()["transpose"], 0.0);
    assert_eq!(ada.post(&format!("{base}/undo"), json!({})).status, 200);
    assert_eq!(audio(), old);
}

#[test]
fn the_browser_makes_the_sound() {
    // The server keeps the song and the shared transport; a browser with the project open renders.
    // This test plays that browser: a socket that offers to render, renders with the same engine
    // (natively here) and sends the WAV back.
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};
    let env = start(vec![]);
    let ada = env.sign_in("ada@example.com");
    let id = new_project(&ada, "Heard");
    let base = format!("/api/projects/{id}");
    let r = ada.post(&format!("{base}/commands"), json!({"commands": [
        {"cmd": "add_track", "name": "Lead"},
        {"cmd": "add_clip", "track": "lead", "start": "1.1.0", "length": "1b", "notes": "C4 1.1.0 1/4; E4 1.2.0 1/4"},
    ]}));
    assert_eq!(r.status, 200, "{}", r.body);
    // the project's files, for the engine in the browser
    let take = wav(0.2);
    assert_eq!(ada.bytes(&format!("{base}/upload?name=take.wav"), &take).status, 200);
    let f = send("GET", &format!("{}{base}/file?path=audio/take.wav", env.url), ada.cookie.as_deref(), &[], None, "");
    assert_eq!((f.status, f.header("content-type")), (200, Some("audio/wav")));
    assert_eq!(f.header("content-length"), Some(take.len().to_string().as_str()), "the whole file");
    for bad in [".token", "audio/../.token", "../../daw.sqlite", "audio/missing.wav"] {
        assert_eq!(ada.get(&format!("{base}/file?path={bad}")).status, 404, "{bad}");
    }
    assert_eq!(env.anon().get(&format!("{base}/file?path=audio/take.wav")).status, 401);
    // render results for jobs that do not exist are refused
    assert_eq!(ada.bytes(&format!("{base}/render-jobs/r1"), &take).status, 404, "project not open in a browser");

    let ws_url = format!("{}/api/projects/{id}/ws", env.url.replace("http://", "ws://"));
    let cookie = ada.cookie.clone().unwrap();
    let (url, data) = (env.url.clone(), env.data.join("projects").join(&id));
    let connect = |cookie: String, ws_url: String| async move {
        let mut req = ws_url.as_str().into_client_request().unwrap();
        req.headers_mut().insert("Cookie", cookie.parse().unwrap());
        let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        let hello: Value = match ws.next().await.unwrap().unwrap() {
            Message::Text(t) => serde_json::from_str(t.as_str()).unwrap(),
            m => panic!("{m:?}"),
        };
        (ws, hello["session"].as_u64().unwrap())
    };
    env.rt.block_on(async move {
        let (mut editor, session) = connect(cookie.clone(), ws_url.clone()).await;
        let (mut other, _) = connect(cookie.clone(), ws_url.clone()).await;
        editor.send(Message::Text(json!({"type": "renderer"}).to_string().into())).await.unwrap();
        // a note played live in one browser is relayed to the others, who play it themselves
        editor.send(Message::Text(json!({"type": "note", "track": "lead", "pitch": 64, "velocity": 90, "on": true}).to_string().into())).await.unwrap();
        loop {
            let Message::Text(t) = tokio::time::timeout(Duration::from_secs(5), other.next()).await.unwrap().unwrap().unwrap() else { continue };
            let v: Value = serde_json::from_str(t.as_str()).unwrap();
            if v["type"] == "note" {
                assert_eq!((v["track"].as_str(), v["pitch"].as_u64(), v["on"].as_bool(), v["from"].as_u64()), (Some("lead"), Some(64), Some(true), Some(session)));
                break;
            }
        }
        // the editor answers the render jobs handed to it
        let (u, d, c) = (url.clone(), data.clone(), cookie.clone());
        tokio::spawn(async move {
            while let Some(Ok(m)) = editor.next().await {
                let Message::Text(t) = m else { continue };
                let v: Value = serde_json::from_str(t.as_str()).unwrap();
                if v["type"] != "render_job" || v["session"].as_u64() != Some(session) {
                    continue;
                }
                let (u, d, c) = (u.clone(), d.clone(), c.clone());
                tokio::task::spawn_blocking(move || {
                    let project: daw::model::Project = serde_json::from_str(&std::fs::read_to_string(d.join("project.json")).unwrap()).unwrap();
                    let opts = daw::render::RenderOpts {
                        from: v["from"].as_i64().unwrap(), to: v["to"].as_i64().unwrap(), tail: v["tail"].as_f64().unwrap(),
                        oversample: v["oversample"].as_u64().unwrap() as usize, sample_rate: v["sample_rate"].as_u64().map(|x| x as u32),
                        tracks: vec![], dry_master: v["dry_master"].as_bool().unwrap(),
                    };
                    let r = daw::render::render(&project, &d, &opts);
                    let bytes = daw::wav::encode(&r.frames, r.sample_rate, daw::wav::BitDepth::F32, false);
                    let job = v["id"].as_str().unwrap();
                    let res = send("POST", &format!("{u}/api/projects/{}/render-jobs/{job}", d.file_name().unwrap().to_str().unwrap()), Some(&c), &[], Some(&bytes), "audio/wav");
                    assert_eq!(res.status, 204, "{}", res.body);
                });
            }
        });
        let (u, c) = (url.clone(), cookie.clone());
        let base2 = base.clone();
        tokio::task::spawn_blocking(move || {
            let an = send("POST", &format!("{u}{base2}/analyze"), Some(&c), &[], Some(b"{}"), "application/json");
            assert_eq!(an.status, 200, "{}", an.body);
            assert!(an.body.contains("LUFS"), "{}", an.body);
            let r = send("POST", &format!("{u}{base2}/render"), Some(&c), &[], Some(br#"{"name":"mix","tail":0.1}"#), "application/json");
            assert_eq!(r.status, 200, "{}", r.body);
            let file = send("GET", &format!("{u}{base2}/renders/mix.wav"), Some(&c), &[], None, "");
            assert_eq!((file.status, file.header("content-type")), (200, Some("audio/wav")));
            // an answer that is not a WAV is refused
            let bad = send("POST", &format!("{u}{base2}/render-jobs/r999"), Some(&c), &[], Some(b"nope"), "audio/wav");
            assert_eq!(bad.status, 400);
            let gone = send("POST", &format!("{u}{base2}/render-jobs/r999"), Some(&c), &[], Some(br#"{"error":"x"}"#), "application/json");
            assert_eq!(gone.status, 404);
        })
        .await
        .unwrap();
    });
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
        assert!(hello["session"].as_u64().is_some());
        assert_eq!(hello["transport"]["playing"], false);
        // messages it does not know (the old audio controls among them) are ignored
        for m in [json!({"type": "audio", "on": true}), json!({"type": "probe", "devices": []}), json!({"type": "note"}), json!("nonsense")] {
            ws.send(Message::Text(m.to_string().into())).await.unwrap();
        }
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
