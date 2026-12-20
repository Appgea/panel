// KEEP: Pocket types into live terminals, so it is full control of the PC. It binds loopback only,
// and `tailscale serve` adds Tailscale-User-Login, which must name a login in config.json pocket.owners.
// A local web page cannot send that header without a preflight, which this server never answers.

use crate::{inbox, live_sessions, platform, DesktopState, MAIN_ID};
use serde_json::{json, Value};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tiny_http::{Header, Method, Request, Response, Server};

const DEFAULT_PORT: u16 = 7393;
const KINDS: &[&str] = &[
    "claude",
    "codex",
    "grok",
    "kosu",
    "kimi",
    "glm",
    "opencode",
    "opencode-kimi-k3",
    "opencode-deepseek-v4-flash",
    "dshline",
    "shell",
];

struct Config {
    port: u16,
    owners: Vec<String>,
}

fn config() -> Option<Config> {
    let text = std::fs::read_to_string(crate::paths::config_file()).ok()?;
    let pocket = serde_json::from_str::<Value>(&text).ok()?.get("pocket")?.clone();
    let owners: Vec<String> = pocket["owners"]
        .as_array()?
        .iter()
        .filter_map(|login| login.as_str().map(|login| login.trim().to_ascii_lowercase()))
        .filter(|login| !login.is_empty())
        .collect();
    let port = pocket["port"].as_u64().and_then(|port| u16::try_from(port).ok()).unwrap_or(DEFAULT_PORT);
    (!owners.is_empty()).then_some(Config { port, owners })
}

pub fn start(app: AppHandle) {
    let Some(config) = config() else {
        return;
    };
    let server = match Server::http(("127.0.0.1", config.port)) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("[pocket] cannot listen on 127.0.0.1:{}: {error}", config.port);
            return;
        }
    };
    let owners = std::sync::Arc::new(config.owners);
    std::thread::spawn(move || {
        for request in server.incoming_requests() {
            let app = app.clone();
            let owners = owners.clone();
            std::thread::spawn(move || handle(&app, &owners, request));
        }
    });
}

fn header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str())
}

fn handle(app: &AppHandle, owners: &[String], mut request: Request) {
    let login = header(&request, "Tailscale-User-Login").unwrap_or_default().trim().to_ascii_lowercase();
    if !owners.contains(&login) {
        let _ = request.respond(Response::from_string("not yours").with_status_code(403));
        return;
    }
    let url = request.url().to_string();
    let path = url.split('?').next().unwrap_or_default().to_string();
    let method = request.method().clone();
    if !path.starts_with("/api/") {
        let _ = request.respond(asset(app, &path));
        return;
    }
    if method == Method::Post && !header(&request, "Content-Type").is_some_and(|kind| kind.starts_with("application/json")) {
        let _ = request.respond(json_response(json!({"error": "content type must be application/json"}), 415));
        return;
    }
    let mut raw = String::new();
    let _ = request.as_reader().take(256 * 1024).read_to_string(&mut raw);
    let body: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({}));
    let parts: Vec<&str> = path.trim_start_matches("/api/").split('/').collect();
    let reply = match (&method, parts.as_slice()) {
        (Method::Get, ["state"]) => Ok(state(app)),
        (Method::Get, ["screen", id, from]) => screen(app, id, from.parse().unwrap_or(0)),
        (Method::Get, ["projects"]) => Ok(projects()),
        (Method::Get, ["inbox"]) => inbox::newest(40).map(|messages| json!(messages.iter().map(report).collect::<Vec<_>>())),
        (Method::Get, ["media", id, index]) => {
            let _ = request.respond(media(id, index.parse().unwrap_or(usize::MAX)));
            return;
        }
        (Method::Post, ["input"]) => input(app, &body),
        (Method::Post, ["open"]) => open(app, &body),
        (Method::Post, ["answer"]) => answer(app, &body),
        (Method::Post, ["fleet"]) => fleet(&body),
        _ => Err("unknown endpoint".to_string()),
    };
    let response = match reply {
        Ok(value) => json_response(value, 200),
        Err(error) => json_response(json!({"error": error}), 400),
    };
    let _ = request.respond(response);
}

fn json_response(value: Value, status: u16) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_string(value.to_string())
        .with_status_code(status)
        .with_header(Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]).expect("static header"))
        .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"no-store"[..]).expect("static header"))
}

fn asset(app: &AppHandle, path: &str) -> Response<std::io::Cursor<Vec<u8>>> {
    let name = match path {
        "/" | "" => "pocket.html".to_string(),
        "/manifest.webmanifest" => {
            let manifest = json!({
                "name": "Pocket Panel", "short_name": "Panel", "start_url": "/", "display": "standalone",
                "background_color": "#0f1115", "theme_color": "#0f1115",
                "icons": [{"src": "/pocket-icon.png", "sizes": "512x512", "type": "image/png"}],
            });
            return Response::from_string(manifest.to_string()).with_header(
                Header::from_bytes(&b"Content-Type"[..], &b"application/manifest+json"[..]).expect("static header"),
            );
        }
        other => other.trim_start_matches('/').to_string(),
    };
    match app.asset_resolver().get(name) {
        Some(found) => Response::from_data(found.bytes)
            .with_header(Header::from_bytes(&b"Content-Type"[..], found.mime_type.as_bytes()).expect("mime header")),
        None => Response::from_string("not found").with_status_code(404),
    }
}

fn state(app: &AppHandle) -> Value {
    let desktop = app.state::<DesktopState>();
    let statuses = desktop.ingress.statuses();
    let asks = desktop.ingress.open_asks();
    let sessions: Vec<Value> = {
        let live = live_sessions(&desktop);
        let terminals = desktop.terminals.lock().unwrap();
        live.into_iter()
            .map(|session| {
                let quiet_ms = terminals.tail(&session.terminal_id, u64::MAX).map_or(u64::MAX, |tail| tail.quiet_ms);
                let asking = asks.iter().any(|ask| ask["session"] == session.instance.as_str());
                let hook = statuses.get(&session.instance).cloned().unwrap_or(Value::Null);
                json!({
                    "id": session.id,
                    "instance": session.instance,
                    "project": session.project,
                    "kind": session.kind,
                    "title": session.title,
                    "quietMs": quiet_ms,
                    "asking": asking,
                    "status": hook["status"],
                    "detail": hook["detail"],
                    "launchedMs": session.launched_ms,
                })
            })
            .collect()
    };
    json!({"sessions": sessions, "asks": asks, "pc": pc()})
}

fn screen(app: &AppHandle, id: &str, from: u64) -> Result<Value, String> {
    let desktop = app.state::<DesktopState>();
    let terminal_id = terminal_of(&desktop, id)?;
    let tail = desktop.terminals.lock().unwrap().tail(&terminal_id, from).ok_or("that session has ended")?;
    serde_json::to_value(tail).map_err(|error| error.to_string())
}

fn terminal_of(desktop: &DesktopState, id: &str) -> Result<String, String> {
    desktop
        .sessions
        .lock()
        .unwrap()
        .get(id)
        .map(|session| session.terminal_id.clone())
        .ok_or_else(|| "no such session".to_string())
}

fn input(app: &AppHandle, body: &Value) -> Result<Value, String> {
    let id = body["id"].as_str().unwrap_or_default();
    let text = body["text"].as_str().filter(|text| !text.is_empty() && text.len() <= 20_000).ok_or("text is empty or too long")?;
    let desktop = app.state::<DesktopState>();
    let terminal_id = terminal_of(&desktop, id)?;
    desktop.terminals.lock().unwrap().write(&terminal_id, text).map_err(|error| error.to_string())?;
    Ok(json!({"ok": true}))
}

fn open(app: &AppHandle, body: &Value) -> Result<Value, String> {
    let kind = body["kind"].as_str().unwrap_or("claude");
    if !KINDS.contains(&kind) {
        return Err(format!("unknown engine: {kind}"));
    }
    let project = body["project"].as_str().filter(|project| !project.trim().is_empty()).unwrap_or(MAIN_ID);
    let mut request = json!({"kind": kind, "project": project, "title": body["title"].as_str().unwrap_or("from the phone")});
    let prompt = body["prompt"].as_str().map(str::trim).unwrap_or_default();
    if !prompt.is_empty() && kind != "shell" {
        if prompt.starts_with('-') || prompt.len() > 20_000 {
            return Err("a prompt cannot start with - or pass 20 000 characters".into());
        }
        request["prompt"] = json!(prompt);
    }
    let reply = crate::session_request(app, "open", &request);
    match reply["error"].as_str() {
        Some(error) => Err(error.to_string()),
        None => Ok(reply),
    }
}

fn answer(app: &AppHandle, body: &Value) -> Result<Value, String> {
    let qid = body["qid"].as_str().ok_or("no question id")?;
    let answered = app.state::<DesktopState>().ingress.answer(qid, body["value"].clone());
    Ok(json!({"ok": answered}))
}

fn projects() -> Value {
    let list: Vec<Value> = crate::all_projects()
        .into_iter()
        .filter(|project| project.exists && project.role != crate::ProjectRole::Collection)
        .map(|project| json!({"id": project.id, "name": project.name}))
        .collect();
    json!({"projects": list, "kinds": KINDS, "main": MAIN_ID})
}

fn report(message: &Value) -> Value {
    let payload = &message["payload"];
    let images = payload["images"].as_array().map_or(0, Vec::len);
    json!({
        "id": message["id"],
        "at": message["at"],
        "project": message["projectName"].as_str().or(message["project"].as_str()),
        "title": payload["title"],
        "text": payload["text"],
        "outcome": payload["outcome"],
        "images": images,
        "captions": payload["images"].as_array().map(|list| list.iter().map(|image| image["caption"].clone()).collect::<Vec<_>>()),
    })
}

fn media(id: &str, index: usize) -> Response<std::io::Cursor<Vec<u8>>> {
    let found = inbox::newest(500).ok().and_then(|messages| {
        let message = messages.into_iter().find(|message| message["id"] == id)?;
        let image = message["payload"]["images"].get(index)?.clone();
        image.as_str().or(image["path"].as_str()).map(PathBuf::from)
    });
    match found.and_then(|path| report_file(&path)) {
        Some((bytes, mime)) => Response::from_data(bytes)
            .with_header(Header::from_bytes(&b"Content-Type"[..], mime.as_bytes()).expect("mime header"))
            .with_header(Header::from_bytes(&b"Cache-Control"[..], &b"private, max-age=86400"[..]).expect("static header")),
        None => Response::from_string("not found").with_status_code(404),
    }
}

fn report_file(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let root = crate::paths::user_root().join("reports").canonicalize().ok()?;
    let path = path.canonicalize().ok()?;
    if !path.starts_with(&root) {
        return None;
    }
    let mime = match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => return None,
    };
    Some((std::fs::read(path).ok()?, mime))
}

fn home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from).unwrap_or_default()
}

fn fleet_on() -> bool {
    crate::paths::user_root().join("state").join("ds-fleet.on").exists()
}

fn pc() -> Value {
    static CACHE: Mutex<Option<(Instant, Value)>> = Mutex::new(None);
    if let Some((at, value)) = CACHE.lock().unwrap().as_ref() {
        if at.elapsed() < Duration::from_secs(60) {
            let mut value = value.clone();
            value["fleet"] = json!(fleet_on());
            return value;
        }
    }
    let probe = cfg!(windows).then(|| {
        platform::command("powershell")
            .args(["-NoProfile", "-Command", "[int]((Get-Date) - (Get-CimInstance Win32_OperatingSystem).LastBootUpTime).TotalHours; [int]((Get-PSDrive C).Free / 1GB)"])
            .output()
    });
    let numbers: Vec<u64> = probe
        .and_then(Result::ok)
        .map(|out| String::from_utf8_lossy(&out.stdout).lines().filter_map(|line| line.trim().parse().ok()).collect())
        .unwrap_or_default();
    let vault = std::fs::metadata(home().join("Desktop").join("projects").join("secrets")).is_ok();
    let value = json!({
        "upHours": numbers.first(),
        "freeGb": numbers.get(1),
        "vault": if vault { "unlocked" } else { "locked" },
        "fleet": fleet_on(),
        "fleetControl": cfg!(windows),
    });
    *CACHE.lock().unwrap() = Some((Instant::now(), value.clone()));
    value
}

fn fleet(body: &Value) -> Result<Value, String> {
    if !cfg!(windows) {
        return Err("the fleet runs on the PC".into());
    }
    let on = body["on"].as_bool().ok_or("say on: true or false")?;
    let script = crate::ops::ops_dir().ok_or("no ops tree")?.join("runbooks").join("ds-fleet.ps1");
    let mut command = platform::command("powershell");
    command.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"]).arg(&script);
    if !on {
        command.arg("-Stop");
    }
    command.spawn().map_err(|error| format!("could not run the fleet script: {error}"))?;
    Ok(json!({"ok": true}))
}
