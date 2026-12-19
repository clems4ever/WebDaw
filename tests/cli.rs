//! The `daw` command line, run as a program: usage, render, import, and call / mcp against a
//! server it starts (and stops with a signal, as a service manager would).

use daw::store::Store;
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

const DAW: &str = env!("CARGO_BIN_EXE_daw");

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("daw-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn run(args: &[&str]) -> Output {
    Command::new(DAW).args(args).env_remove("DAW_TOKEN").output().unwrap()
}
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr)
}

/// A project folder with a short song in it.
fn song(dir: &Path) {
    let mut s = Store::open(dir).unwrap();
    s.apply(&[
        json!({"cmd":"set_project","name":"Cli Song","length":"2b"}),
        json!({"cmd":"add_track","name":"Bass","preset":"saw_bass"}),
        json!({"cmd":"add_clip","track":"bass","start":0,"length":"1b","notes":"A1 1.1.0 1/4; E2 1.3.0 1/4"}),
    ], "test", "setup", false, None).unwrap();
}

#[test]
fn usage_render_and_mistakes() {
    let o = run(&[]);
    assert!(o.status.success() && out(&o).contains("USAGE"), "{}", out(&o));
    assert!(out(&run(&["help"])).contains("daw serve"));

    let dir = tmp("render");
    song(&dir);
    let wav = dir.join("mix.wav");
    let o = run(&["render", "--project", dir.to_str().unwrap(), "--out", wav.to_str().unwrap(), "--bits", "16", "--oversample", "1"]);
    assert!(o.status.success(), "{}", out(&o));
    assert!(out(&o).contains("LUFS integrated"));
    let (frames, sr) = daw::wav::read(&wav).unwrap();
    assert_eq!(sr, 48000);
    assert!(frames.iter().any(|f| f[0].abs() > 0.01), "the render has the bass in it");
    // the default output goes to the project's renders folder
    std::fs::create_dir_all(dir.join("renders")).unwrap();
    assert!(run(&["render", "--project", dir.to_str().unwrap()]).status.success());
    assert!(dir.join("renders/render.wav").exists());

    let o = run(&["render", "--project", dir.to_str().unwrap(), "--bits", "8"]);
    assert!(!o.status.success() && out(&o).contains("--bits must be"));
    // there is no plugin hosting: its old internal commands are unknown, so the usage is shown
    let o = run(&["plugin-scan"]);
    assert!(out(&o).contains("USAGE:") && !out(&o).contains("plugin"), "{}", out(&o));
    let o = run(&["call"]);
    assert!(!o.status.success() && out(&o).contains("usage: daw call"));
    let o = run(&["call", "get_project", "{not json"]);
    assert!(!o.status.success() && out(&o).contains("not valid JSON"));
    let o = run(&["call", "get_project"]);
    assert!(!o.status.success() && out(&o).contains("--token"));
    let o = run(&["call", "get_project", "--token", "t"]);
    assert!(!o.status.success() && out(&o).contains("--project"));
    let o = run(&["call", "get_project", "--token", "t", "--project", "p", "--url", "http://127.0.0.1:9"]);
    assert!(!o.status.success() && out(&o).contains("Is `daw serve` running"));
    let o = run(&["import"]);
    assert!(!o.status.success() && out(&o).contains("usage: daw import"));
    let o = run(&["import", dir.to_str().unwrap()]);
    assert!(!o.status.success() && out(&o).contains("--owner"));
}

struct Server {
    child: Child,
    url: String,
}

impl Server {
    fn start(data: &Path, extra: &[&str]) -> Server {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let web = data.join("web");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::write(web.join("index.html"), "<!doctype html><title>app</title>").unwrap();
        let mut args = vec!["serve".to_string(), "--data".into(), data.display().to_string(), "--port".into(), port.to_string(), "--web".into(), web.display().to_string()];
        args.extend(extra.iter().map(|s| s.to_string()));
        let mut child = Command::new(DAW).args(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let first = lines.next().unwrap().unwrap();
        assert!(first.contains("Web DAW serving"), "{first}");
        let mut rest = vec![];
        for _ in 0..3 {
            rest.push(lines.next().unwrap().unwrap());
        }
        let banner = rest.join("\n");
        if extra.contains(&"--oauth-client-id") {
            assert!(banner.contains("Sign-in: https://accounts.example/auth"), "{banner}");
        } else {
            assert!(banner.contains("Sign-in is off"), "{banner}");
        }
        std::thread::spawn(move || for _ in lines {});
        Server { child, url: format!("http://127.0.0.1:{port}") }
    }

    /// Stop the way systemd or docker do; the server finishes and exits on its own.
    fn stop(mut self) {
        Command::new("kill").args(["-TERM", &self.child.id().to_string()]).status().unwrap();
        let t = Instant::now();
        loop {
            if let Some(st) = self.child.try_wait().unwrap() {
                assert!(st.success(), "a signalled server exits cleanly: {st}");
                return;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "the server did not stop");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn import_serve_call_and_mcp() {
    let src = tmp("src");
    song(&src);
    let data = tmp("data");
    let o = run(&["import", src.to_str().unwrap(), "--data", data.to_str().unwrap(), "--owner", "ada@example.com", "--name", "Imported"]);
    assert!(o.status.success(), "{}", out(&o));
    let id = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let token = std::fs::read_to_string(data.join("projects").join(&id).join(".token")).unwrap().trim().to_string();

    let server = Server::start(&data, &[]);
    let base = ["--url", server.url.as_str(), "--token", token.as_str(), "--project", id.as_str()];
    let call = |extra: &[&str]| run(&[&["call"], extra, &base].concat());

    let o = call(&["get_project"]);
    assert!(o.status.success() && out(&o).contains("Imported"), "{}", out(&o));
    let o = call(&["apply", r#"{"commands":[{"cmd":"set_project","tempo":101}]}"#, "--actor", "cli-agent"]);
    assert!(o.status.success() && out(&o).contains("ok, revision"), "{}", out(&o));
    let o = call(&["describe", r#"{"topic":"set_track"}"#]);
    assert!(out(&o).contains("fields:"));
    let shot = data.join("shot.png");
    let o = call(&["screenshot", "{}", "--out", shot.to_str().unwrap()]);
    assert!(o.status.success() && out(&o).contains("image saved"), "{}", out(&o));
    assert!(std::fs::read(&shot).unwrap().starts_with(b"\x89PNG"));
    let o = call(&["nope"]);
    assert!(!o.status.success() && out(&o).contains("unknown tool"), "{}", out(&o));
    // arguments from stdin
    let mut child = Command::new(DAW).args([&["call", "read", "-"], &base[..]].concat()).stdout(Stdio::piped()).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(br#"{"id":"bass"}"#).unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("Bass"));
    let mut child = Command::new(DAW).args([&["call", "read", "-"], &base[..]].concat()).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(b"nope").unwrap();
    let o = child.wait_with_output().unwrap();
    assert!(!o.status.success() && out(&o).contains("stdin is not valid JSON"));
    // a wrong token
    let o = run(&["call", "get_project", "--url", &server.url, "--token", "wrong", "--project", &id]);
    assert!(!o.status.success());

    // MCP over stdio: requests are answered, notifications are not, errors come back as JSON-RPC
    let mut mcp = Command::new(DAW).args(["mcp", "--url", &server.url, "--token", &token, "--project", &id, "--actor", "stdio-agent"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    for line in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}).to_string(),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
        String::new(),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_project","arguments":{}}}).to_string(),
    ] {
        writeln!(stdin, "{line}").unwrap();
    }
    drop(stdin);
    let o = mcp.wait_with_output().unwrap();
    let replies: Vec<Value> = String::from_utf8_lossy(&o.stdout).lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.iter().map(|r| r["id"].as_i64().unwrap()).collect::<Vec<_>>(), vec![1, 2, 3]);
    assert!(replies[1]["result"]["tools"].as_array().unwrap().len() >= 10);
    assert!(replies[2].to_string().contains("Imported"));
    // with a refused token, requests get JSON-RPC errors
    let mut bad = Command::new(DAW).args(["mcp", "--url", &server.url, "--token", "wrong", "--project", &id]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    writeln!(bad.stdin.take().unwrap(), "{}", json!({"jsonrpc":"2.0","id":9,"method":"tools/list"})).unwrap();
    let o = bad.wait_with_output().unwrap();
    let r: Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    assert_eq!(r["id"], 9);
    assert!(r["error"]["message"].as_str().unwrap().contains("HTTP 401"));
    server.stop();
    // with the server gone: still JSON-RPC errors, and notifications stay unanswered
    let mut gone = Command::new(DAW).args(["mcp", "--url", &server_url_closed(), "--token", "t", "--project", "p"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut s = gone.stdin.take().unwrap();
    writeln!(s, "{}", json!({"jsonrpc":"2.0","method":"notifications/initialized"})).unwrap();
    writeln!(s, "{}", json!({"jsonrpc":"2.0","id":"x","method":"tools/list"})).unwrap();
    drop(s);
    let o = gone.wait_with_output().unwrap();
    let r: Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).trim()).unwrap();
    assert_eq!(r["id"], "x");
    assert!(r["error"]["message"].as_str().unwrap().contains("cannot reach the server"));
    let o = run(&["mcp"]);
    assert!(!o.status.success() && out(&o).contains("--token"));
}

fn server_url_closed() -> String {
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    format!("http://127.0.0.1:{port}")
}

#[test]
fn serve_with_sign_in_and_on_a_busy_port() {
    let data = tmp("serve");
    let s = Server::start(&data, &["--oauth-client-id", "id", "--oauth-client-secret", "secret", "--oauth-auth-url", "https://accounts.example/auth", "--public-url", "https://daw.example/"]);
    let page = ureq::get(&format!("{}/auth/config", s.url)).call().unwrap().into_string().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&page).unwrap(), json!({"google": true}));
    // a second server cannot take the same port
    let port = s.url.rsplit(':').next().unwrap();
    let o = run(&["serve", "--data", data.to_str().unwrap(), "--port", port, "--host", "127.0.0.1"]);
    assert!(!o.status.success() && out(&o).contains("cannot listen"), "{}", out(&o));
    s.stop();
}

#[test]
fn serve_configured_from_the_environment() {
    // as in a container: no flags, every option from a variable
    let data = tmp("serve-env");
    let web = data.join("web");
    std::fs::create_dir_all(&web).unwrap();
    std::fs::write(web.join("index.html"), "<!doctype html><title>app</title>").unwrap();
    // the client secret as a Docker secret: a file, with the newline editors leave at its end
    let secret = data.join("google_client_secret");
    std::fs::write(&secret, "secret\n").unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut child = Command::new(DAW).arg("serve")
        .env("DAW_DATA", &data).env("DAW_HOST", "127.0.0.1").env("DAW_PORT", port.to_string()).env("DAW_WEB", &web)
        .env("DAW_PUBLIC_URL", "https://daw.example/").env("GOOGLE_CLIENT_ID", "id").env("GOOGLE_CLIENT_SECRET_FILE", &secret)
        .env("DAW_OAUTH_AUTH_URL", "https://accounts.example/auth")
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let banner: Vec<String> = (0..4).map(|_| lines.next().unwrap().unwrap()).collect();
    let banner = banner.join("\n");
    assert!(banner.contains(&format!("serving {} on 127.0.0.1:{port}", data.display())), "{banner}");
    assert!(banner.contains("App:  https://daw.example/"), "{banner}");
    assert!(banner.contains("Sign-in: https://accounts.example/auth"), "{banner}");
    std::thread::spawn(move || for _ in lines {});
    let page = ureq::get(&format!("http://127.0.0.1:{port}/")).call().unwrap().into_string().unwrap();
    assert!(page.contains("<title>app</title>"));
    let server = Server { child, url: format!("http://127.0.0.1:{port}") };
    server.stop();
    // a flag wins over its variable, and a port that is not a number is refused clearly
    let o = Command::new(DAW).args(["serve", "--port", "nope"]).env("DAW_PORT", "7890").env("DAW_DATA", &data).output().unwrap();
    assert!(!o.status.success() && out(&o).contains("the port must be a number"), "{}", out(&o));
    let o = Command::new(DAW).arg("serve").env("DAW_PORT", "99999").env("DAW_DATA", &data).output().unwrap();
    assert!(!o.status.success() && out(&o).contains("not \"99999\""), "{}", out(&o));
    // a secret file that cannot be read, an empty one, or a secret given twice stops the server
    let serve = |envs: &[(&str, &std::path::Path)]| {
        let mut c = Command::new(DAW);
        c.args(["serve", "--port", "0"]).env("DAW_DATA", &data).env("GOOGLE_CLIENT_ID", "id");
        for (k, v) in envs { c.env(k, v); }
        c.output().unwrap()
    };
    let o = serve(&[("GOOGLE_CLIENT_SECRET_FILE", &data.join("missing"))]);
    assert!(!o.status.success() && out(&o).contains("cannot read the OAuth client secret from"), "{}", out(&o));
    let empty = data.join("empty");
    std::fs::write(&empty, " \n").unwrap();
    let o = serve(&[("GOOGLE_CLIENT_SECRET_FILE", &empty)]);
    assert!(!o.status.success() && out(&o).contains("is empty"), "{}", out(&o));
    let o = serve(&[("GOOGLE_CLIENT_SECRET_FILE", &secret), ("GOOGLE_CLIENT_SECRET", std::path::Path::new("secret"))]);
    assert!(!o.status.success() && out(&o).contains("give the OAuth client secret once"), "{}", out(&o));
}
