use daw::auth::OAuthProvider;
use daw::render::{render, RenderOpts};
use daw::store::Store;
use daw::{analyze, wav, web};
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

const USAGE: &str = "daw - web DAW server

USAGE:
  daw serve  [--data DIR] [--port 7890] [--host 127.0.0.1] [--web ui/dist] [--public-url URL]
             [--oauth-client-id ID] [--oauth-client-secret SECRET | --oauth-client-secret-file FILE]
             [--oauth-auth-url URL] [--oauth-token-url URL] [--oauth-userinfo-url URL]
             [--admin-token TOKEN | --admin-token-file FILE]
      Run the server: web UI, REST API (/openapi.json, /docs/api/), WebSockets and MCP.
      People sign in with Google: the client id and secret come from the flags, else from
      $GOOGLE_CLIENT_ID and $GOOGLE_CLIENT_SECRET; the secret can instead be read from a file
      (--oauth-client-secret-file or $GOOGLE_CLIENT_SECRET_FILE, e.g. a Docker secret). Register <public-url>/auth/google/callback as
      an authorized redirect URI of that OAuth client. The --oauth-*-url flags replace Google's
      endpoints (the auth URL is opened by the browser; the token and userinfo URLs are called by
      this server), e.g. to use tools/fake-google for a demo.
      The admin API (/api/admin/: users, projects, bans) is on when an admin token of at least
      32 characters is given (--admin-token[-file] or $DAW_ADMIN_TOKEN[_FILE]); callers send it as
      \"Authorization: Bearer <token>\". Keep that API off the public internet if you can.
      DIR (default ./data) holds daw.sqlite (accounts and sharing), projects/<id>/ and samples/.
      Each option can also come from the environment (handy in a container): $DAW_DATA,
      $DAW_HOST, $DAW_PORT, $DAW_WEB, $DAW_PUBLIC_URL, $DAW_OAUTH_AUTH_URL, $DAW_OAUTH_TOKEN_URL,
      $DAW_OAUTH_USERINFO_URL. A flag wins over its variable.
  daw import PROJECT_DIR --owner EMAIL [--name NAME] [--data DIR]
      Copy an existing project folder into the data directory, owned by EMAIL (a later sign-in
      with that address gets it). Prints the new project's id.
  daw mcp    --project ID --token T [--url http://127.0.0.1:7890] [--actor NAME]
      MCP over stdio, bridged to a running server (for agents that launch a local command).
  daw call   TOOL [JSON_ARGS] --project ID --token T [--url URL] [--actor NAME] [--out FILE]
      Call one tool on a project of a running server and print the result. --out saves an image.
  daw render [--project DIR] [--out FILE] [--oversample 2] [--bits 24]
      Render a project folder to WAV without a server.

The token is a project's agent token (its Agents tab); --token defaults to $DAW_TOKEN.";

struct Args {
    pos: Vec<String>,
    flags: std::collections::HashMap<String, String>,
}

fn parse_args() -> Args {
    let mut pos = vec![];
    let mut flags = std::collections::HashMap::new();
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(k) = a.strip_prefix("--") {
            match k.split_once('=') {
                Some((k, v)) => {
                    flags.insert(k.to_string(), v.to_string());
                }
                None => {
                    let v = it.next().unwrap_or_default();
                    flags.insert(k.to_string(), v);
                }
            }
        } else {
            pos.push(a);
        }
    }
    Args { pos, flags }
}

fn flag_or_env(args: &Args, flag: &str, env: &str) -> Option<String> {
    args.flags.get(flag).cloned().filter(|v| !v.trim().is_empty()).or_else(|| std::env::var(env).ok().filter(|v| !v.trim().is_empty()))
}

/// A secret given directly (--FLAG, $ENV) or read from a file (--FLAG-file, $ENV_FILE), such as
/// a Docker secret mounted at /run/secrets/<name>. Giving both is refused rather than silently
/// picking one.
fn secret(args: &Args, flag: &str, env: &str, what: &str) -> anyhow::Result<Option<String>> {
    let (flag_file, env_file) = (format!("{flag}-file"), format!("{env}_FILE"));
    let direct = flag_or_env(args, flag, env);
    let Some(path) = flag_or_env(args, &flag_file, &env_file) else { return Ok(direct) };
    if direct.is_some() {
        anyhow::bail!("give the {what} once: either directly (--{flag}, ${env}) or as a file (--{flag_file}, ${env_file})");
    }
    let path = path.trim();
    let secret = std::fs::read_to_string(path).map_err(|e| anyhow::anyhow!("cannot read the {what} from {path}: {e}"))?;
    let secret = secret.trim();
    if secret.is_empty() {
        anyhow::bail!("the {what} file {path} is empty");
    }
    Ok(Some(secret.to_string()))
}

/// The OAuth client secret (--oauth-client-secret[-file], $GOOGLE_CLIENT_SECRET[_FILE]).
fn client_secret(args: &Args) -> anyhow::Result<Option<String>> {
    secret(args, "oauth-client-secret", "GOOGLE_CLIENT_SECRET", "OAuth client secret")
}

fn agent_token(args: &Args) -> anyhow::Result<String> {
    flag_or_env(args, "token", "DAW_TOKEN").ok_or_else(|| anyhow::anyhow!("give the project's agent token with --token (or $DAW_TOKEN): it is in the project's Agents tab"))
}

fn project_id(args: &Args) -> anyhow::Result<String> {
    args.flags.get("project").cloned().filter(|p| !p.trim().is_empty()).ok_or_else(|| anyhow::anyhow!("give the project's id with --project (it is in the project's address: /p/<id>)"))
}

fn main() {
    let args = parse_args();
    let cmd = args.pos.first().map(|s| s.as_str()).unwrap_or("");
    let project = PathBuf::from(args.flags.get("project").cloned().unwrap_or_else(|| "projects/default".into()));
    let data = PathBuf::from(flag_or_env(&args, "data", "DAW_DATA").unwrap_or_else(|| "data".into()));
    // plugin child processes: these load plugin code so the server never has to
    if matches!(cmd, "plugin-scan" | "plugin-host" | "plugin-presets" | "plugin-preset") {
        let result = match (cmd, &args.pos[1..]) {
            ("plugin-scan", [file]) => daw::clap_host::child_scan(Path::new(file)),
            ("plugin-presets", [file]) => daw::clap_host::child_presets(Path::new(file)),
            ("plugin-preset", [file, kind, preset, out]) => daw::clap_host::child_preset(Path::new(file), kind, Path::new(preset), Path::new(out)),
            ("plugin-host", [file, kind, sr, socket]) => daw::clap_host::child_host(Path::new(file), kind, sr.parse().unwrap_or(48000.0), Path::new(socket)),
            _ => Err("internal command; not meant to be run by hand".to_string()),
        };
        if let Err(e) = result {
            eprintln!("daw {cmd}: {e}");
            std::process::exit(1);
        }
        return;
    }
    // plugins shared by every project of this server
    let plugins = if cmd == "render" { project.join("plugins") } else { data.join("plugins") };
    daw::clap_host::add_search_dirs(vec![plugins.clone()]);
    std::env::set_var("DAW_CLAP_DIRS", plugins);
    if std::env::var("DAW_CLAP_INPROCESS").map(|v| v != "1").unwrap_or(true) {
        if let Ok(exe) = std::env::current_exe() {
            daw::clap_host::use_sandbox(exe);
        }
    }
    let result = match cmd {
        "serve" => serve(&args, &data),
        "import" => import(&args, &data),
        "mcp" => mcp_stdio(&args),
        "call" => call(&args),
        "render" => render_cli(&args, &project),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    };
    if let Err(e) = result {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn serve(args: &Args, data: &Path) -> anyhow::Result<()> {
    let host = flag_or_env(args, "host", "DAW_HOST").unwrap_or_else(|| "127.0.0.1".into());
    let port = match flag_or_env(args, "port", "DAW_PORT") {
        Some(p) => p.trim().parse::<u16>().map_err(|_| anyhow::anyhow!("the port must be a number from 1 to 65535, not \"{p}\""))?,
        None => 7890,
    };
    let web = PathBuf::from(flag_or_env(args, "web", "DAW_WEB").unwrap_or_else(|| "ui/dist".into()));
    // a server listening on every address is reached locally through the loopback one
    let local = if host == "0.0.0.0" || host == "::" { "127.0.0.1" } else { host.as_str() };
    let local_url = if local.contains(':') { format!("http://[{local}]:{port}") } else { format!("http://{local}:{port}") };
    let public_url = flag_or_env(args, "public-url", "DAW_PUBLIC_URL").unwrap_or(local_url).trim_end_matches('/').to_string();
    let oauth = match (flag_or_env(args, "oauth-client-id", "GOOGLE_CLIENT_ID"), client_secret(args)?) {
        (Some(id), Some(secret)) => {
            let mut p = OAuthProvider::google(&id, &secret);
            for (flag, env, field) in [("oauth-auth-url", "DAW_OAUTH_AUTH_URL", &mut p.auth_url), ("oauth-token-url", "DAW_OAUTH_TOKEN_URL", &mut p.token_url), ("oauth-userinfo-url", "DAW_OAUTH_USERINFO_URL", &mut p.userinfo_url)] {
                if let Some(v) = flag_or_env(args, flag, env) {
                    *field = v.trim().to_string();
                }
            }
            Some(p)
        }
        _ => None,
    };
    let signing_in = oauth.as_ref().map(|p| p.auth_url.clone());
    let admin_token = secret(args, "admin-token", "DAW_ADMIN_TOKEN", "admin token")?;
    let admin_on = admin_token.is_some();
    let server = web::Server::open(web::Config { data: data.to_path_buf(), web, public_url: public_url.clone(), oauth, admin_token })?;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        server.spawn_closer();
        let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await.map_err(|e| anyhow::anyhow!("cannot listen on {host}:{port}: {e}"))?;
        println!("Web DAW serving {} on {host}:{port}", data.display());
        println!("  App:  {public_url}/");
        println!("  API:  {public_url}/docs/api/   (spec: {public_url}/openapi.json)");
        match signing_in {
            Some(url) => println!("  Sign-in: {url} (redirect URI {public_url}/auth/google/callback)"),
            None => println!("  Sign-in is off: set GOOGLE_CLIENT_ID and GOOGLE_CLIENT_SECRET or GOOGLE_CLIENT_SECRET_FILE (or the --oauth-client-* flags)"),
        }
        if admin_on {
            println!("  Admin API: {public_url}/api/admin/ (bearer token)");
        }
        // Ctrl-C or SIGTERM (systemd, docker stop) finish the requests in flight and exit cleanly
        axum::serve(listener, web::router(server)).with_graceful_shutdown(shutdown_signal()).await?;
        println!("stopped");
        Ok(())
    })
}

async fn shutdown_signal() {
    let ctrl_c = async { tokio::signal::ctrl_c().await.ok() };
    #[cfg(unix)]
    let term = async { tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok()?.recv().await };
    #[cfg(not(unix))]
    let term = std::future::pending::<Option<()>>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}

fn import(args: &Args, data: &Path) -> anyhow::Result<()> {
    let src = args.pos.get(1).ok_or_else(|| anyhow::anyhow!("usage: daw import PROJECT_DIR --owner EMAIL [--name NAME] [--data DIR]"))?;
    let owner = args.flags.get("owner").ok_or_else(|| anyhow::anyhow!("give the owner's email with --owner"))?;
    let id = web::import_project(data, Path::new(src), owner, args.flags.get("name").map(|s| s.as_str()))?;
    println!("{id}");
    Ok(())
}

fn base_url(args: &Args) -> String {
    args.flags.get("url").cloned().unwrap_or_else(|| "http://127.0.0.1:7890".into()).trim_end_matches('/').to_string()
}

fn post(url: &str, token: &str, body: &str) -> anyhow::Result<(u16, String)> {
    let resp = ureq::post(url).set("Authorization", &format!("Bearer {token}")).set("Content-Type", "application/json").send_string(body);
    match resp {
        Ok(r) => {
            let status = r.status();
            Ok((status, r.into_string()?))
        }
        Err(ureq::Error::Status(code, r)) => Ok((code, r.into_string().unwrap_or_default())),
        Err(e) => Err(anyhow::anyhow!("cannot reach the server at {url}: {e}. Is `daw serve` running?")),
    }
}

/// Bridge newline-delimited JSON-RPC on stdin/stdout to the server's /mcp endpoint.
fn mcp_stdio(args: &Args) -> anyhow::Result<()> {
    let token = agent_token(args)?;
    let actor = args.flags.get("actor").cloned().unwrap_or_else(|| "agent".into());
    let url = format!("{}/mcp/{}?actor={}", base_url(args), project_id(args)?, daw::auth::encode(&actor));
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match post(&url, &token, &line) {
            Ok((202, _)) => continue,
            Ok((200, body)) => body,
            Ok((code, body)) => {
                let id = serde_json::from_str::<serde_json::Value>(&line).ok().and_then(|v| v.get("id").cloned());
                match id {
                    Some(id) => serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": format!("server returned HTTP {code}: {body}")}}).to_string(),
                    None => continue,
                }
            }
            Err(e) => {
                let id = serde_json::from_str::<serde_json::Value>(&line).ok().and_then(|v| v.get("id").cloned());
                match id {
                    Some(id) => serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": e.to_string()}}).to_string(),
                    None => continue,
                }
            }
        };
        writeln!(stdout, "{}", reply.trim())?;
        stdout.flush()?;
    }
    Ok(())
}

fn call(args: &Args) -> anyhow::Result<()> {
    let tool = args.pos.get(1).ok_or_else(|| anyhow::anyhow!("usage: daw call TOOL [JSON_ARGS]"))?;
    let mut body: serde_json::Value = match args.pos.get(2) {
        Some(s) if s == "-" => {
            let mut text = String::new();
            std::io::stdin().read_to_string(&mut text)?;
            serde_json::from_str(&text).map_err(|e| anyhow::anyhow!("stdin is not valid JSON: {e}"))?
        }
        Some(s) => serde_json::from_str(s).map_err(|e| anyhow::anyhow!("arguments are not valid JSON: {e}"))?,
        None => serde_json::json!({}),
    };
    if let Some(a) = args.flags.get("actor") {
        body["actor"] = serde_json::json!(a);
    }
    let token = agent_token(args)?;
    let (code, text) = post(&format!("{}/api/projects/{}/tool/{}", base_url(args), project_id(args)?, tool), &token, &body.to_string())?;
    let v: serde_json::Value = serde_json::from_str(&text).unwrap_or(serde_json::json!({"error": text}));
    if code != 200 {
        anyhow::bail!("{}", v.get("error").and_then(|e| e.as_str()).unwrap_or("request failed"));
    }
    println!("{}", v.get("text").and_then(|t| t.as_str()).unwrap_or("").trim_end());
    if let Some(img) = v.get("image_png_base64").and_then(|i| i.as_str()) {
        use base64::Engine as _;
        let out = args.flags.get("out").cloned().unwrap_or_else(|| format!("{tool}.png"));
        std::fs::write(&out, base64::engine::general_purpose::STANDARD.decode(img)?)?;
        println!("image saved to {out}");
    }
    Ok(())
}

fn render_cli(args: &Args, project: &Path) -> anyhow::Result<()> {
    let store = Store::open(project)?;
    let p = store.project.clone();
    let mut opts = RenderOpts::full(&p);
    if let Some(os) = args.flags.get("oversample").and_then(|s| s.parse().ok()) {
        opts.oversample = os;
    }
    let depth = wav::BitDepth::parse(args.flags.get("bits").map(|s| s.as_str()).unwrap_or("24")).ok_or_else(|| anyhow::anyhow!("--bits must be 16, 24 or 32f"))?;
    let started = std::time::Instant::now();
    let r = render(&p, project, &opts);
    let render_secs = started.elapsed().as_secs_f64();
    let out = PathBuf::from(args.flags.get("out").cloned().unwrap_or_else(|| project.join("renders").join("render.wav").display().to_string()));
    std::fs::write(&out, wav::encode(&r.frames, r.sample_rate, depth, true))?;
    let a = analyze::analyze(&r.frames, r.sample_rate);
    println!("rendered {} ({:.1}s of audio in {:.2}s, {:.0}x real time; analysis and file writing took {:.2}s more)", out.display(), a.duration_s, render_secs, a.duration_s / render_secs.max(1e-9), started.elapsed().as_secs_f64() - render_secs);
    println!("{:.1} LUFS integrated, true peak {:.2} dBTP", a.lufs_integrated, a.true_peak_db);
    Ok(())
}
