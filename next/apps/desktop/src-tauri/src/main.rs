#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]


mod android;
mod code_nav;
mod debug;
mod flags;
mod fleet_tabs;
mod history;
mod inbox;
mod launch;
mod leases;
mod lid;
mod live;
mod made;
mod modules;
mod notebook;
mod ops;
mod ops_map;
mod paths;
mod platform;
mod pocket;
mod projects;
mod project_desk;
mod pulse;
mod reports;
mod sim;
mod skills;
mod skill_sessions;
mod sprints;
mod targets;
mod workspace;

use panel_core::PanelEvent;
use panel_ingress::{ChangeStep, EventSink, Ingress, ProjectEvent};
use panel_terminal::{SpawnSpec, TerminalChunk, TerminalManager, TerminalSink};
use projects::{GitOverview, GitState, Project, ProjectRole, WorkFile};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_deep_link::DeepLinkExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_notification::NotificationExt;

const AGENT_EVENT: &str = "panel-agent-event";
const TERMINAL_EVENT: &str = "panel-terminal-output";
const RUN_OUTPUT_EVENT: &str = "panel-run-output";
const SHUTDOWN_EVENT: &str = "panel-shutdown-requested";
const PORTFOLIO_EVENT: &str = "panel-portfolio-changed";
const SPRINTS_EVENT: &str = "panel-sprints-changed";
const OPS_EVENT: &str = "panel-ops-changed";

#[derive(Clone, serde::Serialize)]
struct Session {
    id: String,
    project: String,
    kind: String,
    title: String,
    terminal_id: String,
    cwd: PathBuf,
    #[serde(skip)]
    instance: String,
    #[serde(skip)]
    launched_ms: i64,
    #[serde(skip)]
    resumed: Option<String>,
}

struct DesktopState {
    terminals: Mutex<TerminalManager>,
    debugger: Arc<debug::DebugManager>,
    ingress: Ingress,
    sessions: Mutex<HashMap<String, Session>>,
    sleeping: Mutex<HashMap<String, Sleeper>>,
    sims: Arc<Mutex<HashMap<String, sim::SimMeta>>>,
    panel_home: PathBuf,
    shutdown_prompt_pending: AtomicBool,
    shutdown_approved: AtomicBool,
    wall_live: AtomicBool,
    made: made::MadeWatch,
}

#[derive(Clone)]
struct Sleeper {
    session: Session,
    conversation: String,
    screen: String,
}

const CPO_ID: &str = "appgea";

fn cpo_root() -> Result<Project, String> {
    let path = ops::ops_dir().ok_or("no ops tree — set opsRoot in config.json")?;
    Ok(Project {
        id: CPO_ID.to_string(),
        name: "appgea".to_string(),
        exists: path.is_dir(),
        path,
        group: String::new(),
        role: ProjectRole::Leaf,
        project_type: "generic".into(),
        parent_id: String::new(),
        extension_id: String::new(),
    })
}

const MAIN_ID: &str = "main-folder";

fn main_root() -> Result<Project, String> {
    let path = projects::main_folder().ok_or("no main folder — set mainFolder in config.json")?;
    Ok(Project {
        id: MAIN_ID.to_string(),
        name: "Main folder".to_string(),
        exists: path.is_dir(),
        path,
        group: String::new(),
        role: ProjectRole::Leaf,
        project_type: "generic".into(),
        parent_id: String::new(),
        extension_id: String::new(),
    })
}

#[tauri::command]
async fn main_folder_project() -> Result<Project, String> {
    off_main(main_root).await
}

fn preprompt_paths() -> Result<(PathBuf, PathBuf), String> {
    let live = ops::ops_dir().ok_or("no ops tree — set opsRoot in config.json")?;
    let default = crate::paths::resources_root().join("ops-template/ops/AGENTS.md");
    Ok((live.join("AGENTS.md"), default))
}

#[tauri::command]
fn manager_project() -> Result<Project, String> {
    cpo_root()
}

#[tauri::command]
fn cpo_preprompt() -> Result<String, String> {
    let (live, default) = preprompt_paths()?;
    std::fs::read_to_string(&live)
        .or_else(|_| std::fs::read_to_string(&default))
        .map_err(|error| format!("could not read the preprompt: {error}"))
}

#[tauri::command]
fn set_cpo_preprompt(text: String) -> Result<(), String> {
    let (live, _) = preprompt_paths()?;
    std::fs::write(&live, text).map_err(|error| format!("could not save the preprompt: {error}"))
}

#[tauri::command]
fn reset_cpo_preprompt() -> Result<String, String> {
    let (live, default) = preprompt_paths()?;
    let text = std::fs::read_to_string(&default)
        .map_err(|error| format!("no shipped preprompt to reset to: {error}"))?;
    std::fs::write(&live, &text)
        .map_err(|error| format!("could not restore the preprompt: {error}"))?;
    Ok(text)
}


#[tauri::command]
async fn sprint_board() -> Result<sprints::Board, String> {
    off_main(sprints::board).await
}

#[tauri::command]
async fn sprint_set_goal(
    sprint: String,
    index: usize,
    text: String,
    state: String,
) -> Result<(), String> {
    off_main(move || sprints::set_goal(&sprint, index, &text, &state)).await
}

#[tauri::command]
async fn sprint_add_goal(
    sprint: String,
    app: String,
    owner: String,
    text: String,
    done_when: String,
) -> Result<(), String> {
    off_main(move || sprints::add_goal(&sprint, &app, &owner, &text, &done_when)).await
}

#[tauri::command]
async fn sprint_log(sprint: String, text: String) -> Result<(), String> {
    off_main(move || sprints::log(&sprint, &text)).await
}

#[tauri::command]
async fn sprint_read(sprint: String) -> Result<String, String> {
    off_main(move || sprints::read_raw(&sprint)).await
}

#[tauri::command]
async fn sprint_write(sprint: String, text: String, expect: String) -> Result<(), String> {
    off_main(move || sprints::write_raw(&sprint, &text, &expect)).await
}

#[tauri::command]
async fn sprint_create(
    id: String,
    title: String,
    starts: String,
    ends: String,
    focus: Vec<String>,
) -> Result<sprints::Sprint, String> {
    off_main(move || sprints::create(&id, &title, &starts, &ends, &focus)).await
}

fn decode_url_path(path: &str) -> Option<String> {
    let bytes = path.trim_start_matches('/').as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = bytes.get(index + 1..index + 3)?;
            let text = std::str::from_utf8(hex).ok()?;
            decoded.push(u8::from_str_radix(text, 16).ok()?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

fn resolve_asset(
    home: &Path,
    project: &Project,
    projects: &[Project],
    path: &str,
) -> Option<PathBuf> {
    let raw = path.trim();
    if raw.is_empty() {
        return None;
    }
    let asked = match raw.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME")?).join(rest),
        None => PathBuf::from(raw),
    };

    let mut allowed: Vec<PathBuf> = projects.iter().map(|entry| entry.path.clone()).collect();
    allowed.push(home.to_path_buf());
    allowed.push(std::env::temp_dir());
    allowed.push(PathBuf::from("/tmp"));
    if let Some(user_home) = std::env::var_os("HOME") {
        allowed.push(PathBuf::from(user_home));
    }
    let allowed: Vec<PathBuf> = allowed
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .collect();

    let mut candidates: Vec<PathBuf> = Vec::new();
    if asked.is_absolute() {
        candidates.push(asked.clone());
    } else {
        candidates.push(project.path.join(&asked));
        for entry in projects {
            if entry.id != project.id {
                candidates.push(entry.path.join(&asked));
            }
        }
        if let Some(parent) = project.path.parent() {
            candidates.push(parent.join(&asked));
        }
        candidates.push(home.join(&asked));
        candidates.push(std::env::temp_dir().join(&asked));
    }

    candidates.into_iter().find_map(|candidate| {
        let file = candidate.canonicalize().ok()?;
        if !file.is_file() {
            return None;
        }
        allowed
            .iter()
            .any(|root| file.starts_with(root))
            .then_some(file)
    })
}

type ProtocolRequest = tauri::http::Request<Vec<u8>>;
type ProtocolResponse = tauri::http::Response<Vec<u8>>;

fn project_icon_response(request: &ProtocolRequest) -> ProtocolResponse {
    let id = decode_url_path(request.uri().path()).unwrap_or_default();
    let project = all_projects().into_iter().find(|project| project.id == id);
    let icon = project.as_ref().and_then(projects::cached_app_icon);

    let Some(path) = icon else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("empty icon response");
    };
    let Ok(metadata) = path.metadata() else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("unreadable icon response");
    };
    let etag = file_etag(&metadata);
    if request
        .headers()
        .get("if-none-match")
        .and_then(|value| value.to_str().ok())
        == Some(etag.as_str())
    {
        return tauri::http::Response::builder()
            .status(304)
            .header("ETag", etag)
            .body(Vec::new())
            .expect("unchanged icon response");
    }
    let Ok(body) = std::fs::read(&path) else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("unreadable icon response");
    };
    tauri::http::Response::builder()
        .status(200)
        .header("Content-Type", image_content_type(&path))
        .header("Content-Length", body.len())
        .header("Cache-Control", "no-cache")
        .header("ETag", etag)
        .body(body)
        .expect("project icon response")
}

fn project_asset_response(panel_home: &Path, request: &ProtocolRequest) -> ProtocolResponse {
    let decoded = decode_url_path(request.uri().path()).unwrap_or_default();
    let relative = decoded.trim_start_matches('/');
    let Some((id, path)) = relative.split_once('/') else {
        return tauri::http::Response::builder()
            .status(400)
            .body(Vec::new())
            .expect("bad project asset response");
    };
    let projects = all_projects();
    let Some(project) = projects.iter().find(|project| project.id == id) else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("unknown project asset response");
    };
    let Some(file) = resolve_asset(panel_home, project, &projects, path) else {
        return tauri::http::Response::builder()
            .status(403)
            .body(Vec::new())
            .expect("confined project asset response");
    };
    let Ok(metadata) = file.metadata() else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("missing project asset response");
    };
    let etag = file_etag(&metadata);
    if request
        .headers()
        .get("if-none-match")
        .and_then(|value| value.to_str().ok())
        == Some(etag.as_str())
    {
        return tauri::http::Response::builder()
            .status(304)
            .header("ETag", etag)
            .body(Vec::new())
            .expect("unchanged project asset response");
    }
    let total = metadata.len();
    let range_header = request
        .headers()
        .get("range")
        .and_then(|value| value.to_str().ok());
    let if_range_matches = request
        .headers()
        .get("if-range")
        .and_then(|value| value.to_str().ok())
        .is_none_or(|value| value == etag);
    let range = byte_range(if if_range_matches { range_header } else { None }, total);
    if matches!(range, Some(Err(()))) {
        return tauri::http::Response::builder()
            .status(416)
            .header("Accept-Ranges", "bytes")
            .header("Content-Range", format!("bytes */{total}"))
            .header("ETag", etag)
            .body(Vec::new())
            .expect("invalid project asset range response");
    }
    let partial = range.and_then(Result::ok);
    let (start, end) = partial.unwrap_or((0, total.saturating_sub(1)));
    let length = if total == 0 { 0 } else { end - start + 1 };
    let body = if request.method() == tauri::http::Method::HEAD {
        Ok(Vec::new())
    } else if partial.is_some() {
        read_file_range(&file, start, end)
    } else {
        std::fs::read(&file)
    };
    let Ok(body) = body else {
        return tauri::http::Response::builder()
            .status(404)
            .body(Vec::new())
            .expect("unreadable project asset response");
    };
    let mut response = tauri::http::Response::builder()
        .status(if partial.is_some() { 206 } else { 200 })
        .header("Content-Type", image_content_type(&file))
        .header("Content-Length", length)
        .header("Accept-Ranges", "bytes")
        .header("Cache-Control", "no-cache")
        .header("ETag", etag);
    if partial.is_some() {
        response = response.header(
            "Content-Range",
            format!("bytes {start}-{end}/{total}"),
        );
    }
    if let Some(origin) = request
        .headers()
        .get("origin")
        .and_then(|value| value.to_str().ok())
        .filter(|origin| app_origin(origin))
    {
        response = response
            .header("Access-Control-Allow-Origin", origin)
            .header("Vary", "Origin");
    }
    response.body(body).expect("project asset response")
}

fn module_response(panel_home: &Path, request: &ProtocolRequest) -> ProtocolResponse {
    let uri = request.uri();
    let path = match uri.query() {
        Some(query) => format!("{}?{}", uri.path(), query),
        None => uri.path().to_string(),
    };
    let response = modules::serve(
        panel_home,
        &path,
        request.method().as_str(),
        request.body().clone(),
    );
    tauri::http::Response::builder()
        .status(response.status)
        .header("Content-Type", response.content_type)
        .body(response.body)
        .unwrap_or_else(|_| {
            tauri::http::Response::builder()
                .status(500)
                .body(Vec::new())
                .expect("empty response")
        })
}

fn app_origin(origin: &str) -> bool {
    origin == "tauri://localhost"
        || origin == "http://tauri.localhost"
        || origin.starts_with("http://localhost:")
        || origin.starts_with("http://127.0.0.1:")
}

fn image_content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "avif" => "image/avif",
        "heic" => "image/heic",
        "aiff" | "aif" => "audio/aiff",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "pdf" => "application/pdf",
        "json" => "application/json",
        "md" | "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn byte_range(value: Option<&str>, total: u64) -> Option<Result<(u64, u64), ()>> {
    let value = value?;
    let Some(spec) = value.strip_prefix("bytes=") else {
        return Some(Err(()));
    };
    if spec.contains(',') || total == 0 {
        return Some(Err(()));
    }
    let Some((start, end)) = spec.split_once('-') else {
        return Some(Err(()));
    };
    if start.is_empty() {
        let Ok(suffix) = end.parse::<u64>() else {
            return Some(Err(()));
        };
        if suffix == 0 {
            return Some(Err(()));
        }
        return Some(Ok((total.saturating_sub(suffix), total - 1)));
    }
    let Ok(start) = start.parse::<u64>() else {
        return Some(Err(()));
    };
    if start >= total {
        return Some(Err(()));
    }
    let end = if end.is_empty() {
        total - 1
    } else {
        match end.parse::<u64>() {
            Ok(end) => end.min(total - 1),
            Err(_) => return Some(Err(())),
        }
    };
    Some((start <= end).then_some((start, end)).ok_or(()))
}

fn read_file_range(path: &Path, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let length = end - start + 1;
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::Start(start))?;
    let mut body = Vec::with_capacity(length.min(usize::MAX as u64) as usize);
    file.take(length).read_to_end(&mut body)?;
    Ok(body)
}

fn file_etag(metadata: &std::fs::Metadata) -> String {
    let changed = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("\"{:x}-{changed:x}\"", metadata.len())
}

fn live_sessions(state: &DesktopState) -> Vec<Session> {
    let sessions: Vec<Session> = state.sessions.lock().unwrap().values().cloned().collect();
    let mut terminals = state.terminals.lock().unwrap();
    sessions
        .into_iter()
        .filter(|session| terminals.is_running(&session.terminal_id))
        .collect()
}

fn guard_shutdown(app: &AppHandle) -> bool {
    let state = app.state::<DesktopState>();
    if state.shutdown_approved.load(Ordering::SeqCst) {
        return false;
    }
    let sessions: Vec<Session> = live_sessions(&state)
        .into_iter()
        .filter(|session| session.kind != fleet_tabs::KIND)
        .collect();
    if !state.shutdown_prompt_pending.swap(true, Ordering::SeqCst)
        && app.emit(SHUTDOWN_EVENT, sessions).is_err()
    {
        state.shutdown_prompt_pending.store(false, Ordering::SeqCst);
    }
    true
}

fn find_project(id: &str) -> Result<Project, String> {
    if id == CPO_ID {
        return cpo_root();
    }
    if id == MAIN_ID {
        return main_root();
    }
    all_projects()
        .into_iter()
        .find(|project| project.id == id)
        .ok_or_else(|| format!("unknown project: {id}"))
}

fn standalone_project() -> Option<Project> {
    let args: Vec<String> = std::env::args().collect();
    let from_args = args
        .windows(2)
        .find(|pair| pair[0] == "--project")
        .map(|pair| PathBuf::from(&pair[1]));
    let path =
        from_args.or_else(|| std::env::var_os("PANEL_SINGLE_PROJECT").map(PathBuf::from))?;
    let path = path.canonicalize().ok()?;
    let id = path.file_name()?.to_string_lossy().into_owned();
    Some(Project {
        name: id.replace(['_', '-'], " "),
        id,
        exists: path.is_dir(),
        path,
        group: String::new(),
        role: ProjectRole::Leaf,
        project_type: "generic".into(),
        parent_id: String::new(),
        extension_id: String::new(),
    })
}

fn all_projects() -> Vec<Project> {
    standalone_project()
        .map(|project| vec![project])
        .unwrap_or_else(projects::load)
}

#[derive(serde::Serialize)]
struct LaunchContext {
    single_project: Option<String>,
}

#[tauri::command]
fn launch_context() -> LaunchContext {
    let single = standalone_project();
    LaunchContext {
        single_project: single.map(|project| project.id),
    }
}


async fn off_main<T, F>(work: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
async fn list_projects() -> Result<Vec<Project>, String> {
    off_main(move || Ok(all_projects())).await
}

#[tauri::command]
async fn list_groups() -> Result<Vec<projects::Group>, String> {
    off_main(|| Ok(projects::groups())).await
}

#[tauri::command]
async fn set_project_group(project: String, group: String) -> Result<(), String> {
    off_main(move || projects::set_group(&project, &group)).await
}

#[tauri::command]
async fn add_group(name: String) -> Result<Vec<projects::Group>, String> {
    off_main(move || projects::add_group(&name)).await
}

#[tauri::command]
async fn project_modules(project: String) -> Result<projects::ProjectModules, String> {
    off_main(move || {
        let project = find_project(&project)?;
        projects::modules(&project.path)
    })
    .await
}

#[tauri::command]
async fn add_project(
    state: State<'_, DesktopState>,
    path: String,
    name: Option<String>,
) -> Result<Project, String> {
    let project = off_main(move || projects::add(Path::new(path.trim()), name)).await?;
    state.ingress.register_project(&project.id, &project.path);
    Ok(project)
}

#[tauri::command]
async fn pick_project_folder(app: AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.dialog()
        .file()
        .set_title("Add a project")
        .pick_folder(move |picked| {
            let _ = tx.send(picked);
        });
    let picked = rx.recv().map_err(|error| error.to_string())?;
    Ok(picked.map(|path| path.to_string()))
}

fn watch_portfolio(app: AppHandle) {
    let file = projects::config_path();
    let Some(dir) = file.parent().map(Path::to_path_buf) else {
        return;
    };
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(mut watcher) = notify::recommended_watcher(tx) else {
            return;
        };
        if notify::Watcher::watch(&mut watcher, &dir, notify::RecursiveMode::NonRecursive).is_err()
        {
            return;
        }
        while let Ok(event) = rx.recv() {
            let Ok(event) = event else { continue };
            if !event.paths.iter().any(|path| path == &file) {
                continue;
            }
            while rx
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_ok()
            {}
            let _ = app.emit(PORTFOLIO_EVENT, ());
        }
    });
}

fn watch_sprints(app: AppHandle) {
    let Some(dir) = ops::ops_dir().map(|ops| ops.join("sprints")) else {
        return;
    };
    std::thread::spawn(move || {
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(mut watcher) = notify::recommended_watcher(tx) else {
            return;
        };
        if notify::Watcher::watch(&mut watcher, &dir, notify::RecursiveMode::NonRecursive).is_err()
        {
            return;
        }
        while let Ok(event) = rx.recv() {
            let Ok(event) = event else { continue };
            if !event
                .paths
                .iter()
                .any(|path| path.extension().and_then(|e| e.to_str()) == Some("md"))
            {
                continue;
            }
            while rx
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_ok()
            {}
            let _ = app.emit(SPRINTS_EVENT, ());
        }
    });
}

fn watch_ops(app: AppHandle) {
    let Some(ops) = ops::ops_dir() else {
        return;
    };
    std::thread::spawn(move || {
        let (tx, rx) = std::sync::mpsc::channel();
        let Ok(mut watcher) = notify::recommended_watcher(tx) else {
            return;
        };
        let watched = [ops.clone(), ops.join("log"), ops.join("rollouts")];
        for dir in watched.iter().filter(|dir| dir.is_dir()) {
            let _ = notify::Watcher::watch(&mut watcher, dir, notify::RecursiveMode::NonRecursive);
        }
        let read = |path: &Path| {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            match path.parent() {
                Some(parent) if parent == ops => name == "now.md" || name == "portfolio.yaml",
                Some(_) => name.ends_with(".md"),
                None => false,
            }
        };
        while let Ok(event) = rx.recv() {
            let Ok(event) = event else { continue };
            if !event.paths.iter().any(|path| read(path)) {
                continue;
            }
            while rx
                .recv_timeout(std::time::Duration::from_millis(200))
                .is_ok()
            {}
            let _ = app.emit(OPS_EVENT, ());
        }
    });
}

#[tauri::command]
async fn open_project_folder(project: String, path: Option<String>) -> Result<(), String> {
    off_main(move || {
        let project = find_project(&project)?;
        let folder = match path
            .as_deref()
            .map(str::trim)
            .filter(|path| !path.is_empty())
        {
            Some(path) => confine(&project.path, path)?,
            None => project
                .path
                .canonicalize()
                .map_err(|error| error.to_string())?,
        };
        if !folder.is_dir() {
            return Err(format!("not a folder: {}", folder.display()));
        }
        open_folder(&folder)
    })
    .await
}

fn open_folder(folder: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let mut command = crate::platform::command("open");
    #[cfg(target_os = "windows")]
    let mut command = crate::platform::command("explorer");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = crate::platform::command("xdg-open");

    command
        .arg(folder)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("could not open {}: {error}", folder.display()))
}

#[tauri::command]
fn open_revenuecat_setup(project_id: Option<String>) -> Result<(), String> {
    let project_id = project_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if let Some(value) = project_id {
        if !value.starts_with("proj")
            || !value.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
            })
        {
            return Err("invalid RevenueCat project id".to_string());
        }
    }
    let url = project_id
        .map(|value| format!("https://app.revenuecat.com/projects/{value}/overview"))
        .unwrap_or_else(|| "https://app.revenuecat.com/projects/".to_string());

    #[cfg(target_os = "macos")]
    let mut command = crate::platform::command("open");
    #[cfg(target_os = "windows")]
    let mut command = crate::platform::command("explorer");
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = crate::platform::command("xdg-open");
    command
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|error| format!("could not open RevenueCat: {error}"))
}

#[tauri::command]
async fn project_dashboard(project: String) -> Result<GitState, String> {
    off_main(move || Ok(projects::git_state(&find_project(&project)?.path))).await
}

#[tauri::command]
async fn ops_map() -> Result<ops_map::OpsMap, String> {
    off_main(ops_map::read).await
}

#[tauri::command]
async fn live_world(state: State<'_, DesktopState>) -> Result<live::World, String> {
    require_monitor()?;
    let mut hosted: HashMap<String, String> = state
        .ingress
        .conversations()
        .into_iter()
        .map(|(instance, conversation)| (conversation, instance))
        .collect();
    for (id, sleeper) in state.sleeping.lock().unwrap().iter() {
        hosted.insert(sleeper.conversation.clone(), id.clone());
    }
    for session in state.sessions.lock().unwrap().values() {
        if let Some(conversation) = &session.resumed {
            hosted.entry(conversation.clone()).or_insert_with(|| session.id.clone());
        }
    }
    let mut world = off_main(|| Ok(live::scan())).await?;
    for a in &mut world.agents {
        a.panel = a.session.as_ref().and_then(|s| hosted.get(s)).cloned();
    }
    Ok(world)
}

#[tauri::command]
async fn live_stop(pid: u32) -> Result<(), String> {
    require_monitor()?;
    off_main(move || {
        if !live::stoppable(pid) {
            return Err(format!("{pid} is not an agent or a job Live shows"));
        }
        live::stopped_by_owner(pid);
        let pid = pid.to_string();
        // A Windows console program gets no polite signal from outside its console, so it and its children just end.
        let (program, args) = if cfg!(windows) { ("taskkill", vec!["/PID", &pid, "/T", "/F"]) } else { ("kill", vec!["-TERM", &pid]) };
        let status = platform::command(program).args(args).status().map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("{program} exited {status}"));
        }
        Ok(())
    })
    .await
}

#[tauri::command]
async fn project_standings() -> Result<Vec<pulse::Standing>, String> {
    off_main(|| Ok(pulse::standings())).await
}

#[tauri::command]
async fn project_activity(project: String) -> Result<pulse::Activity, String> {
    off_main(move || Ok(pulse::activity(&find_project(&project)?.path))).await
}

#[tauri::command]
async fn git_overview(repo: String, limit: Option<usize>) -> Result<GitOverview, String> {
    off_main(move || projects::git_overview(Path::new(&repo), limit.unwrap_or(160))).await
}

#[tauri::command]
async fn debug_profiles(project: String) -> Result<Vec<debug::DebugProfile>, String> {
    off_main(move || {
        let found = find_project(&project)?;
        debug::profiles(&found.path)
    })
    .await
}

#[tauri::command]
async fn debug_targets(project: String) -> Result<Vec<targets::Target>, String> {
    off_main(move || {
        let found = find_project(&project)?;
        let kind = sim::kind_of(&found.path)
            .ok_or_else(|| "this project has no runnable target".to_string())?;
        Ok(targets::list_for_debug(
            &found.path,
            kind,
            &format!("debug:{project}"),
        ))
    })
    .await
}

#[tauri::command]
fn debug_status(state: State<'_, DesktopState>, project: String) -> debug::DebugStatus {
    state.debugger.status(&project)
}

#[tauri::command]
async fn debug_breakpoints(
    project: String,
) -> Result<std::collections::BTreeMap<String, Vec<u32>>, String> {
    off_main(move || {
        let _ = find_project(&project)?;
        Ok(debug::breakpoints(&project))
    })
    .await
}

#[tauri::command]
async fn debug_set_breakpoints(
    state: State<'_, DesktopState>,
    project: String,
    path: String,
    lines: Vec<u32>,
) -> Result<(), String> {
    let debugger = state.debugger.clone();
    off_main(move || {
        let found = find_project(&project)?;
        debugger.set_breakpoints(&project, &found.path, &path, lines)
    })
    .await
}

#[tauri::command]
async fn debug_start(
    app: AppHandle,
    state: State<'_, DesktopState>,
    project: String,
    profile: String,
    target: Option<String>,
) -> Result<debug::DebugProfile, String> {
    let debugger = state.debugger.clone();
    off_main(move || {
        let found = find_project(&project)?;
        debugger.start(app, &project, &found.path, &profile, target.as_deref())
    })
    .await
}

#[tauri::command]
async fn debug_request(
    state: State<'_, DesktopState>,
    project: String,
    command: String,
    arguments: Value,
) -> Result<Value, String> {
    let debugger = state.debugger.clone();
    off_main(move || debugger.request(&project, &command, arguments)).await
}

#[tauri::command]
async fn debug_stop(state: State<'_, DesktopState>, project: String) -> Result<(), String> {
    let debugger = state.debugger.clone();
    off_main(move || debugger.stop(&project)).await
}

#[tauri::command]
async fn project_working_set(project: String) -> Result<Vec<WorkFile>, String> {
    off_main(move || Ok(projects::git_working_set(&find_project(&project)?.path))).await
}

#[tauri::command]
fn list_sessions(state: State<'_, DesktopState>) -> Vec<Session> {
    state.sessions.lock().unwrap().values().cloned().collect()
}

#[tauri::command]
async fn skills_catalog(
    state: State<'_, DesktopState>,
    session: Option<String>,
) -> Result<Vec<skills::SkillEntry>, String> {
    let cwd = match session {
        Some(id) => Some(state.sessions.lock().unwrap().get(&id)
            .ok_or("Session has ended. Select another session")?.cwd.clone()),
        None => None,
    };
    off_main(move || skills::catalog(cwd)).await
}

#[tauri::command]
async fn skills_read(path: String) -> Result<String, String> {
    off_main(move || skills::read(path)).await
}

#[tauri::command]
async fn skills_read_document(path: String) -> Result<skills::SkillDocument, String> {
    off_main(move || skills::read_document(path)).await
}

#[tauri::command]
async fn skills_session_policy(state: State<'_, DesktopState>, session: String)
    -> Result<skill_sessions::Policy, String> {
    if !state.sessions.lock().unwrap().contains_key(&session) {
        return Err("Session has ended".into());
    }
    off_main(move || skill_sessions::policy(&session)).await
}

#[tauri::command]
async fn skills_session_set(state: State<'_, DesktopState>, session: String,
    path: String, enabled: Option<bool>) -> Result<skill_sessions::Policy, String> {
    let found = state.sessions.lock().unwrap().get(&session).cloned().ok_or("Session has ended")?;
    off_main(move || {
        let entries = skills::catalog(Some(found.cwd))?;
        let entry = entries.iter().find(|entry| entry.path == path).ok_or("Skill is no longer available")?;
        let native = entry.provider == found.kind || entry.source == "panel" ||
            (found.kind == "codex" && entry.provider == "shared");
        if !matches!(found.kind.as_str(), "claude" | "codex") || !native || entry.source == "plugin" || entry.archived {
            return Err("This skill uses its provider's native controls".into());
        }
        if found.kind == "claude" && entries.iter().filter(|other|
            (other.provider == "claude" || other.source == "panel") && other.name == entry.name).count() > 1 {
            return Err("Several Claude skills share this name. Use the native skills menu".into());
        }
        skill_sessions::set(&session, &path, enabled)
    }).await
}

#[tauri::command]
async fn skills_session_restart(app: AppHandle, state: State<'_, DesktopState>,
    session: String, cols: u16, rows: u16) -> Result<Session, String> {
    let found = state.sessions.lock().unwrap().get(&session).cloned().ok_or("Session has ended")?;
    if !matches!(found.kind.as_str(), "claude" | "codex") {
        return Err("Skill controls support Claude and Codex sessions".into());
    }
    skill_sessions::launch_args(&session, &found.kind, &found.cwd)?;
    if found.kind == "claude" {
        skill_sessions::claude_overrides(&session, &found.cwd)?;
    }
    stop_session(state.clone(), session.clone()).await?;
    let result = open_session(app, state.clone(), found.project.clone(), found.kind.clone(),
        cols, rows, Some(found.cwd.to_string_lossy().into_owned()), Reopen {
            id: Some(session.clone()), title: Some(found.title.clone()),
            resume: vec![if found.kind == "claude" { "--resume" } else { "resume" }.into()],
            ..Reopen::default()
        }).await;
    if result.is_err() {
        state.sessions.lock().unwrap().insert(session, found);
    }
    result
}

#[tauri::command]
async fn skills_save(path: Option<String>, name: String, description: String,
    body: String, expected: Option<String>, department: Option<String>) -> Result<skills::SkillEntry, String> {
    off_main(move || skills::save(path, name, description, body, expected, department)).await
}

#[tauri::command]
async fn skills_resources(path: String) -> Result<Vec<String>, String> {
    off_main(move || skills::resources(path)).await
}

#[tauri::command]
async fn skills_resource_read(path: String, relative: String) -> Result<String, String> {
    off_main(move || skills::resource_read(path, relative)).await
}

#[tauri::command]
async fn skills_resource_save(path: String, relative: String, content: String, expected: Option<String>) -> Result<(), String> {
    off_main(move || skills::resource_save(path, relative, content, expected)).await
}

#[tauri::command]
async fn skills_archive(path: String) -> Result<(), String> {
    off_main(move || skills::archive(path)).await
}

#[tauri::command]
fn skills_usage(state: State<'_, DesktopState>, session: String) -> Result<Value, String> {
    let sessions = state.sessions.lock().unwrap();
    let found = sessions.get(&session).ok_or("Session has ended")?;
    Ok(serde_json::json!({
        "supported": found.kind == "claude",
        "used": state.ingress.skill_uses(&found.instance),
    }))
}

#[tauri::command]
async fn start_session(
    app: AppHandle,
    state: State<'_, DesktopState>,
    project: String,
    kind: String,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
) -> Result<Session, String> {
    open_session(
        app,
        state,
        project,
        kind,
        cols,
        rows,
        cwd,
        Reopen::default(),
    )
    .await
}


fn history_roots() -> Vec<(String, PathBuf)> {
    let mut roots: Vec<(String, PathBuf)> = all_projects()
        .into_iter()
        .map(|project| (project.id, project.path))
        .collect();
    if let Ok(manager) = cpo_root() {
        roots.push((manager.id, manager.path));
    }
    roots
}

#[derive(serde::Serialize)]
struct SessionHistory {
    #[serde(flatten)]
    history: history::History,
    open: HashMap<String, String>,
}

#[tauri::command]
async fn session_history(state: State<'_, DesktopState>, days: Option<u64>) -> Result<SessionHistory, String> {
    let days = days.unwrap_or(history::DAYS).clamp(1, 90);
    let mut open: HashMap<String, String> = state
        .ingress
        .conversations()
        .into_iter()
        .map(|(instance, conversation)| (conversation, instance))
        .collect();
    for (id, sleeper) in state.sleeping.lock().unwrap().iter() {
        open.insert(sleeper.conversation.clone(), id.clone());
    }
    let history = off_main(move || Ok(history::history(days, &history_roots()))).await?;
    Ok(SessionHistory { history, open })
}

#[tauri::command]
async fn search_history(query: String, days: Option<u64>) -> Result<Vec<history::Hit>, String> {
    let days = days.unwrap_or(history::DAYS).clamp(1, 90);
    off_main(move || Ok(history::search(&query, days, &history_roots(), 200))).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn resume_history(
    app: AppHandle,
    state: State<'_, DesktopState>,
    project: String,
    agent: String,
    conversation: String,
    cwd: String,
    cols: u16,
    rows: u16,
) -> Result<Session, String> {
    let Some((kind, resume)) = history::resume_args(&agent, &conversation) else {
        return Err(format!("Panel cannot resume a {agent} session."));
    };
    if let Some(open) = state.ingress.conversations().into_iter().find(|(_, held)| *held == conversation) {
        return Err(format!("That conversation is already open in terminal {}.", open.0));
    }
    if let Some((id, _)) = state.sleeping.lock().unwrap().iter().find(|(_, sleeper)| sleeper.conversation == conversation) {
        return Err(format!("That conversation is asleep in terminal {id}. Wake it there."));
    }
    if !Path::new(&cwd).is_dir() {
        return Err(format!("The folder it ran in is gone: {cwd}"));
    }
    open_session(app, state, project, kind.into(), cols, rows, Some(cwd), Reopen {
        resume,
        conversation: Some(conversation),
        ..Reopen::default()
    })
    .await
}


static PENDING_LINKS: Mutex<Vec<String>> = Mutex::new(Vec::new());
const LINK_EVENT: &str = "panel-link";

fn queue_links(app: &AppHandle, urls: impl IntoIterator<Item = String>) {
    let urls: Vec<String> = urls
        .into_iter()
        .filter(|url| url.starts_with("appgeapanel:"))
        .collect();
    if urls.is_empty() {
        return;
    }
    PENDING_LINKS.lock().unwrap().extend(urls);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    let _ = app.emit(LINK_EVENT, ());
}

fn channel_file(name: &str) -> PathBuf {
    let root = paths::user_root();
    match service() {
        "monitor" => root.join(format!("fleet-{name}")),
        "portfolio" => root.join(format!("projects-{name}")),
        _ => root.join(name),
    }
}

#[tauri::command]
fn take_links() -> Vec<String> {
    let mut links = std::mem::take(&mut *PENDING_LINKS.lock().unwrap());
    let file = channel_file("pending-links");
    if let Ok(text) = std::fs::read_to_string(&file) {
        let _ = std::fs::remove_file(&file);
        let kept = text.lines().map(str::trim).filter(|url| url.starts_with("appgeapanel:"));
        links.splice(0..0, kept.map(String::from));
    }
    links
}

#[derive(Default)]
struct Reopen {
    id: Option<String>,
    resume: Vec<String>,
    title: Option<String>,
    conversation: Option<String>,
    env: Vec<(String, String)>,
}

const OPENCODE_DEEPSEEK: &str = "opencode/deepseek-v4.1-flash-free";

const TASK_KIND: &str = "task";

fn kind_program(kind: &str) -> (&str, Vec<String>) {
    match kind {
        "opencode-kimi-k3" => ("opencode", vec!["--model".into(), "kimi/kimi-k3".into()]),
        "opencode-deepseek-v4-flash" => {
            ("opencode", vec!["--model".into(), OPENCODE_DEEPSEEK.into()])
        }
        other => (other, Vec::new()),
    }
}

#[allow(clippy::too_many_arguments)]
async fn open_session(
    app: AppHandle,
    state: State<'_, DesktopState>,
    project: String,
    kind: String,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    reopen: Reopen,
) -> Result<Session, String> {
    let id = project.clone();
    let found = off_main(move || find_project(&id)).await?;
    if found.role == ProjectRole::Collection {
        return Err(format!("project {} is a collection", found.id));
    }
    if !found.exists {
        return Err(format!(
            "project folder is missing: {}",
            found.path.display()
        ));
    }
    let start_in = cwd
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .unwrap_or_else(|| found.path.clone());
    let event_app = app.clone();
    let sink: TerminalSink = Arc::new(move |chunk: TerminalChunk| {
        let _ = event_app.emit(TERMINAL_EVENT, chunk);
    });

    let mut spec = SpawnSpec::shell(&start_in, cols, rows);
    let instance = if kind == "shell" {
        String::new()
    } else {
        reopen.id.clone().unwrap_or_else(uuid_v4)
    };
    let mut lead = reopen.resume.clone();
    let (program, model_args) = if kind == TASK_KIND {
        if lead.is_empty() {
            return Err("a task tab needs a command after --".into());
        }
        (lead.remove(0), Vec::new())
    } else {
        let (program, model_args) = kind_program(&kind);
        (program.to_string(), model_args)
    };
    let session_id = reopen.id.clone().unwrap_or_else(|| {
        if instance.is_empty() { uuid_v4() } else { instance.clone() }
    });

    if kind != "shell" {
        let port = state.ingress.port();
        let role = if project == CPO_ID { launch::Role::Manager } else { launch::Role::Worker };
        let mut wiring = match kind.as_str() {
            "claude" => launch::agent_args(&state.panel_home, port, &instance, role),
            "codex" => launch::codex_args(&state.panel_home, port, &instance, role),
            "grok" => launch::grok_args(&state.panel_home, role),
            _ => launch::AgentLaunch { args: Vec::new() },
        };
        wiring.args.extend(skill_sessions::launch_args(&session_id, &kind, &start_in)?);
        if kind == "claude" {
            let overrides = skill_sessions::claude_overrides(&session_id, &start_in)?;
            launch::apply_skill_overrides(&mut wiring, &instance, overrides)?;
        }
        state.ingress.register_agent(&instance, &project, &found.path);
        let mut args = lead;
        args.extend(model_args);
        args.extend(wiring.args);
        spec = spec
            .run(program, args)
            .with_env("PANEL_PORT", port.to_string())
            .with_env("PANEL_INSTANCE", instance.clone())
            .with_env(
                "PANEL_SEND",
                state
                    .panel_home
                    .join("panel_send.py")
                    .to_string_lossy()
                    .into_owned(),
            );
        for (key, value) in &reopen.env {
            spec = spec.with_env(key.clone(), value.clone());
        }
    }

    let terminal_id = state
        .terminals
        .lock()
        .unwrap()
        .spawn(spec, sink)
        .map_err(|error| {
            if !instance.is_empty() {
                state.ingress.unregister_agent(&instance);
            }
            eprintln!(
                "[panel] start_session failed: kind={kind} project={project} cwd={} PATH={:?} — {error:#}",
                start_in.display(),
                std::env::var("PATH").unwrap_or_default(),
            );
            error.to_string()
        })?;

    let seat = 1 + state
        .sessions
        .lock()
        .unwrap()
        .values()
        .filter(|s| s.project == project && s.kind == kind)
        .count();
    let title = reopen.title.unwrap_or(if seat == 1 {
        kind.clone()
    } else {
        format!("{kind} {seat}")
    });

    let session = Session {
        id: session_id,
        project,
        kind,
        title,
        terminal_id,
        cwd: start_in,
        instance,
        launched_ms: history::now_ms(),
        resumed: reopen.conversation,
    };
    state
        .sessions
        .lock()
        .unwrap()
        .insert(session.id.clone(), session.clone());
    if session.project != CPO_ID && session.project != MAIN_ID {
        state.made.watch(&app, &session.project, &found.path);
    }
    if let Err(error) = skill_sessions::mark_applied(&session.id) {
        eprintln!("[panel] could not record applied skill settings: {error}");
    }
    Ok(session)
}


#[derive(serde::Serialize, serde::Deserialize)]
struct SavedSession {
    id: String,
    project: String,
    kind: String,
    title: String,
    cwd: PathBuf,
    screen: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    conversation: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    asleep: bool,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedWall {
    saved_at: u64,
    sessions: Vec<SavedSession>,
}

#[derive(Clone, serde::Serialize)]
struct RestoredSession {
    session: Session,
    screen: String,
    asleep: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RestoredWall {
    saved_at: u64,
    sessions: Vec<RestoredSession>,
}

fn service() -> &'static str {
    option_env!("PANEL_SERVICE").unwrap_or("combined")
}

fn require_monitor() -> Result<(), String> {
    match service() {
        "monitor" | "combined" => Ok(()),
        _ => Err("Open Appgea Fleet".into()),
    }
}

fn wall_path(app: &AppHandle) -> Option<PathBuf> {
    let dir = app.path().app_local_data_dir().ok()?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir.join("wall.json"))
}

fn resume_args(kind: &str) -> Vec<String> {
    match kind {
        "claude" => vec!["--continue".into()],
        "codex" => vec!["resume".into(), "--last".into()],
        "dshline" => vec!["--resume".into()],
        _ => Vec::new(),
    }
}

fn save_wall(app: &AppHandle, state: &DesktopState) {
    let Some(path) = wall_path(app) else {
        eprintln!("[panel] no app-data folder — the wall was not saved");
        return;
    };
    let sessions: Vec<Session> = state.sessions.lock().unwrap().values().cloned().collect();
    let screens: Vec<(Session, String)> = {
        let terminals = state.terminals.lock().unwrap();
        sessions
            .into_iter()
            .filter(|session| !["sim", "task", fleet_tabs::KIND].contains(&session.kind.as_str()))
            .filter(|session| session.cwd.is_dir())
            .map(|session| {
                let screen = terminals.screen(&session.terminal_id).unwrap_or_default();
                (session, screen)
            })
            .collect()
    };
    let saved: Vec<SavedSession> = {
        screens
            .into_iter()
            .map(|(session, screen)| SavedSession {
                screen,
                conversation: sleep_conversation(state, &session),
                asleep: false,
                id: session.id,
                project: session.project,
                kind: session.kind,
                title: session.title,
                cwd: session.cwd,
            })
            .collect()
    };
    let sleepers: Vec<Sleeper> = state.sleeping.lock().unwrap().values().cloned().collect();
    let saved: Vec<SavedSession> = saved
        .into_iter()
        .chain(sleepers.into_iter().filter(|sleeper| sleeper.session.cwd.is_dir()).map(|sleeper| {
            SavedSession {
                screen: sleeper.screen,
                conversation: Some(sleeper.conversation),
                asleep: true,
                id: sleeper.session.id,
                project: sleeper.session.project,
                kind: sleeper.session.kind,
                title: sleeper.session.title,
                cwd: sleeper.session.cwd,
            }
        }))
        .collect();
    let wall = SavedWall {
        saved_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_secs())
            .unwrap_or(0),
        sessions: saved,
    };
    match serde_json::to_vec_pretty(&wall) {
        Ok(bytes) => {
            let tmp = path.with_extension("json.tmp");
            if let Err(error) = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, &path)) {
                eprintln!(
                    "[panel] could not save the wall to {}: {error}",
                    path.display()
                );
            }
        }
        Err(error) => eprintln!("[panel] could not encode the wall: {error}"),
    }
}

#[tauri::command]
async fn restore_wall(
    app: AppHandle,
    state: State<'_, DesktopState>,
    cols: u16,
    rows: u16,
) -> Result<RestoredWall, String> {
    let empty = || RestoredWall {
        saved_at: 0,
        sessions: Vec::new(),
    };
    state.wall_live.store(true, Ordering::SeqCst);
    let Some(path) = wall_path(&app) else {
        return Ok(empty());
    };
    let Ok(bytes) = std::fs::read(&path) else {
        return Ok(empty()); // no snapshot: a first run, or a wall that was empty
    };
    let _ = std::fs::remove_file(&path);
    let wall: SavedWall = match serde_json::from_slice(&bytes) {
        Ok(parsed) => parsed,
        Err(error) => {
            eprintln!("[panel] the saved wall could not be read: {error}");
            return Ok(empty());
        }
    };
    let saved_at = wall.saved_at;

    let mut resumed: HashSet<(String, PathBuf)> = wall
        .sessions
        .iter()
        .filter(|saved| {
            saved
                .conversation
                .as_deref()
                .is_some_and(|conversation| resume_into(&saved.kind, conversation).is_some())
        })
        .map(|saved| (saved.kind.clone(), saved.cwd.clone()))
        .collect();
    let mut out = Vec::new();
    for saved in wall.sessions {
        if saved.kind == TASK_KIND {
            continue;
        }
        let exact = saved
            .conversation
            .clone()
            .and_then(|conversation| Some((resume_into(&saved.kind, &conversation)?, conversation)));
        if saved.asleep {
            if let Some((_, conversation)) = exact {
                let session = Session {
                    id: saved.id.clone(),
                    project: saved.project,
                    kind: saved.kind,
                    title: saved.title,
                    terminal_id: uuid_v4(),
                    cwd: saved.cwd,
                    instance: saved.id,
                    launched_ms: history::now_ms(),
                    resumed: Some(conversation.clone()),
                };
                state.sleeping.lock().unwrap().insert(
                    session.id.clone(),
                    Sleeper {
                        session: session.clone(),
                        conversation,
                        screen: saved.screen.clone(),
                    },
                );
                out.push(RestoredSession {
                    session,
                    screen: saved.screen,
                    asleep: true,
                });
            }
            continue;
        }
        let key = (saved.kind.clone(), saved.cwd.clone());
        let first = resumed.insert(key);
        if exact.is_none() && !first && saved.kind == "claude" {
            continue; // nothing was ever asked in it, so it would come back blank and never finish
        }
        let (resume, conversation) = match exact {
            Some((args, conversation)) => (args, Some(conversation)),
            None if first => (resume_args(&saved.kind), None),
            None => (Vec::new(), None),
        };
        let reopen = Reopen {
            id: Some(saved.id.clone()),
            resume,
            title: Some(saved.title.clone()),
            conversation,
            ..Reopen::default()
        };
        match open_session(
            app.clone(),
            state.clone(),
            saved.project.clone(),
            saved.kind.clone(),
            cols,
            rows,
            Some(saved.cwd.to_string_lossy().into_owned()),
            reopen,
        )
        .await
        {
            Ok(session) => out.push(RestoredSession {
                session,
                screen: saved.screen,
                asleep: false,
            }),
            Err(error) => eprintln!(
                "[panel] could not restore {} on {}: {error}",
                saved.kind, saved.project
            ),
        }
    }
    Ok(RestoredWall {
        saved_at,
        sessions: out,
    })
}

#[tauri::command]
async fn live_wall(state: State<'_, DesktopState>) -> Result<RestoredWall, String> {
    let awake: Vec<Session> = live_sessions(&state)
        .into_iter()
        .filter(|session| session.kind != "sim" && session.kind != "task")
        .collect();
    let mut sessions: Vec<RestoredSession> = {
        let terminals = state.terminals.lock().unwrap();
        awake
            .into_iter()
            .map(|session| RestoredSession {
                screen: terminals.screen(&session.terminal_id).unwrap_or_default(),
                session,
                asleep: false,
            })
            .collect()
    };
    sessions.extend(state.sleeping.lock().unwrap().values().map(|sleeper| RestoredSession {
        session: sleeper.session.clone(),
        screen: sleeper.screen.clone(),
        asleep: true,
    }));
    Ok(RestoredWall { saved_at: 0, sessions })
}

#[tauri::command]
async fn session_cwd(
    state: State<'_, DesktopState>,
    session: String,
) -> Result<Option<String>, String> {
    let terminal_id = state
        .sessions
        .lock()
        .unwrap()
        .get(&session)
        .map(|found| found.terminal_id.clone());
    let Some(terminal_id) = terminal_id else {
        return Ok(None);
    };
    let pid = state.terminals.lock().unwrap().pid(&terminal_id);
    let Some(pid) = pid else { return Ok(None) };
    Ok(off_main(move || process_cwd(pid)).await?)
}

#[tauri::command]
async fn session_busy(state: State<'_, DesktopState>, session: String) -> Result<bool, String> {
    let found = state
        .sessions
        .lock()
        .unwrap()
        .get(&session)
        .map(|found| (found.terminal_id.clone(), found.kind.clone()));
    let Some((terminal_id, kind)) = found else {
        return Ok(false);
    };
    if kind == "sim" || kind == "task" {
        return Ok(true);
    }
    let (pid, foreground) = {
        let terminals = state.terminals.lock().unwrap();
        (
            terminals.pid(&terminal_id),
            terminals.foreground_pid(&terminal_id),
        )
    };
    let Some(pid) = pid else { return Ok(false) };
    let Some(foreground) = foreground else {
        return Ok(true);
    };
    Ok(foreground != pid)
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: u32) -> Result<Option<String>, String> {
    let out = crate::platform::command("/usr/sbin/lsof")
        .args(["-a", "-d", "cwd", "-Fn", "-p", &pid.to_string()])
        .output()
        .map_err(|error| error.to_string())?;
    let text = String::from_utf8_lossy(&out.stdout);
    let path = text
        .lines()
        .find(|line| line.starts_with('n'))
        .map(|line| line[1..].to_string())
        .filter(|path| Path::new(path).is_dir());
    Ok(path)
}

#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Result<Option<String>, String> {
    Ok(std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()
        .filter(|path| path.is_dir())
        .map(|path| path.to_string_lossy().into_owned()))
}

#[cfg(all(windows, target_pointer_width = "64"))]
fn process_cwd(pid: u32) -> Result<Option<String>, String> {
    use std::ffi::{c_void, OsString};
    use std::os::windows::ffi::OsStringExt;

    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn ReadProcessMemory(
            process: *mut c_void,
            base: *const c_void,
            buffer: *mut c_void,
            size: usize,
            read: *mut usize,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process: *mut c_void,
            class: u32,
            info: *mut c_void,
            len: u32,
            returned: *mut u32,
        ) -> i32;
    }
    const PROCESS_QUERY_INFORMATION: u32 = 0x0400;
    const PROCESS_VM_READ: u32 = 0x0010;
    const PEB_PROCESS_PARAMETERS: usize = 0x20;
    const PARAMS_CURRENT_DIRECTORY: usize = 0x38;

    unsafe fn read_into(process: *mut c_void, address: usize, out: *mut c_void, size: usize) -> bool {
        let mut got = 0usize;
        ReadProcessMemory(process, address as *const c_void, out, size, &mut got) != 0 && got == size
    }
    unsafe fn read_usize(process: *mut c_void, address: usize) -> Option<usize> {
        let mut value = 0usize;
        read_into(process, address, (&mut value as *mut usize).cast(), 8).then_some(value)
    }

    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if process.is_null() {
            return Ok(None);
        }
        let wide = (|| {
            let mut basic = [0usize; 6];
            let size = std::mem::size_of_val(&basic) as u32;
            if NtQueryInformationProcess(process, 0, basic.as_mut_ptr().cast(), size, std::ptr::null_mut()) != 0 {
                return None;
            }
            let params = read_usize(process, basic[1] + PEB_PROCESS_PARAMETERS)?;
            let mut length = 0u16;
            if !read_into(process, params + PARAMS_CURRENT_DIRECTORY, (&mut length as *mut u16).cast(), 2) {
                return None;
            }
            let buffer = read_usize(process, params + PARAMS_CURRENT_DIRECTORY + 8)?;
            let mut wide = vec![0u16; usize::from(length) / 2];
            if wide.is_empty() || !read_into(process, buffer, wide.as_mut_ptr().cast(), wide.len() * 2) {
                return None;
            }
            Some(wide)
        })();
        CloseHandle(process);
        let Some(wide) = wide else { return Ok(None) };
        let text = OsString::from_wide(&wide).to_string_lossy().into_owned();
        let trimmed = if text.len() > 3 { text.trim_end_matches('\\') } else { text.as_str() };
        Ok(Some(trimmed.to_string()).filter(|path| Path::new(path).is_dir()))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", all(windows, target_pointer_width = "64"))))]
fn process_cwd(_pid: u32) -> Result<Option<String>, String> {
    Ok(None)
}

#[tauri::command]
async fn stop_session(state: State<'_, DesktopState>, session: String) -> Result<(), String> {
    state.sleeping.lock().unwrap().remove(&session);
    if let Some(name) = fleet_tabs::name_of(&session) {
        fleet_tabs::dismiss(name);
    }
    let Some(found) = state.sessions.lock().unwrap().remove(&session) else {
        return Ok(());
    };
    end_session(&state, found).await
}

fn open_fleet(app: &AppHandle, state: &DesktopState, run: &fleet_tabs::Running, live: &[String]) -> Result<Session, String> {
    let _opening = fleet_tabs::OPENING.lock().unwrap();
    let id = fleet_tabs::session_id(&run.name);
    if let Some(open) = state.sessions.lock().unwrap().get(&id) {
        return Ok(open.clone());
    }
    let (program, args) = fleet_tabs::program(&run.name, live, &fleet_tabs::socket())?;
    let home = (!run.app.is_empty())
        .then(ops::ops_dir)
        .flatten()
        .and_then(|ops| sprints::resolve_apps(&ops).into_iter().find(|a| a.key == run.app))
        .and_then(|a| a.project)
        .and_then(|id| find_project(&id).ok())
        .filter(|p| p.exists && p.role != ProjectRole::Collection);
    let project = match home {
        Some(project) => project,
        None => main_root()?,
    };
    let event_app = app.clone();
    let sink: TerminalSink = Arc::new(move |chunk: TerminalChunk| {
        let _ = event_app.emit(TERMINAL_EVENT, chunk);
    });
    let spec = SpawnSpec::shell(&project.path, 120, 34).run(program, args);
    let terminal_id = state
        .terminals
        .lock()
        .unwrap()
        .spawn(spec, sink)
        .map_err(|error| error.to_string())?;
    let session = Session {
        id: id.clone(),
        project: project.id,
        kind: fleet_tabs::KIND.into(),
        title: run.title.clone(),
        terminal_id,
        cwd: project.path,
        instance: String::new(),
        launched_ms: history::now_ms(),
        resumed: None,
    };
    state.sessions.lock().unwrap().insert(id, session.clone());
    let _ = app.emit(SESSION_OPENED_EVENT, RestoredSession { session: session.clone(), screen: String::new(), asleep: false });
    Ok(session)
}

fn watch_fleet(app: AppHandle) {
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(8));
        loop {
            let live = fleet_tabs::live_sessions(&fleet_tabs::socket());
            fleet_tabs::forget_gone(&live);
            let state = app.state::<DesktopState>();
            for run in fleet_tabs::running(&fleet_tabs::units_json(), &live) {
                if fleet_tabs::dismissed(&run.name) {
                    continue;
                }
                if let Err(error) = open_fleet(&app, &state, &run, &live) {
                    eprintln!("[panel] fleet unit {} did not open: {error}", run.name);
                }
            }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
    });
}

#[tauri::command]
async fn open_fleet_unit(app: AppHandle, name: String) -> Result<Session, String> {
    require_monitor()?;
    off_main(move || {
        let live = fleet_tabs::live_sessions(&fleet_tabs::socket());
        let run = fleet_tabs::running(&fleet_tabs::units_json(), &live)
            .into_iter()
            .find(|run| run.name == name)
            .ok_or_else(|| format!("no fleet unit runs as {name}"))?;
        fleet_tabs::welcome(&name);
        open_fleet(&app, &app.state::<DesktopState>(), &run, &live)
    })
    .await
}

async fn end_session(state: &DesktopState, found: Session) -> Result<(), String> {
    if !found.instance.is_empty() {
        state.ingress.unregister_agent(&found.instance);
    }
    if !state.sessions.lock().unwrap().values().any(|other| other.project == found.project) {
        state.made.unwatch(&found.project);
    }
    let closing = state.terminals.lock().unwrap().take(&found.terminal_id);
    if let Some(closing) = closing {
        off_main(move || Ok(closing.end())).await?;
    }
    Ok(())
}


#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct SessionMemory {
    bytes: Option<u64>,
    can_sleep: bool,
}

fn resume_into(kind: &str, conversation: &str) -> Option<Vec<String>> {
    history::resume_args(kind_program(kind).0, conversation).map(|(_, args)| args)
}

fn can_sleep(state: &DesktopState, session: &Session, awake: &[Session]) -> bool {
    if session.instance.is_empty() || session.project == CPO_ID {
        return false;
    }
    let engine = kind_program(&session.kind).0;
    if engine == "claude" {
        return state.ingress.conversations().contains_key(&session.instance);
    }
    history::can_resume(engine)
        && !awake.iter().any(|other| {
            other.id != session.id && kind_program(&other.kind).0 == engine && other.cwd == session.cwd
        })
}

enum Lookup {
    Nothing,
    Known(String),
    Store {
        engine: String,
        cwd: PathBuf,
        since_ms: i64,
        resumed: Option<String>,
        taken: HashSet<String>,
    },
}

impl Lookup {
    fn of(state: &DesktopState, session: &Session) -> Self {
        let awake: Vec<Session> = state.sessions.lock().unwrap().values().cloned().collect();
        if !can_sleep(state, session, &awake) {
            return Lookup::Nothing;
        }
        let engine = kind_program(&session.kind).0;
        if engine == "claude" {
            return state
                .ingress
                .conversations()
                .remove(&session.instance)
                // Claude names its conversation at the next prompt. Until then it is the one the tab was opened
                // on: without it a second restart brought the tab back blank and lost its conversation.
                .or_else(|| session.resumed.clone())
                .filter(|conversation| resume_into(&session.kind, conversation).is_some())
                .map_or(Lookup::Nothing, Lookup::Known);
        }
        let taken = state.sleeping.lock().unwrap().values().map(|sleeper| sleeper.conversation.clone()).collect();
        Lookup::Store {
            engine: engine.to_string(),
            cwd: session.cwd.clone(),
            since_ms: session.launched_ms,
            resumed: session.resumed.clone(),
            taken,
        }
    }

    fn run(self) -> Option<String> {
        match self {
            Lookup::Nothing => None,
            Lookup::Known(conversation) => Some(conversation),
            Lookup::Store { engine, cwd, since_ms, resumed, taken } => {
                history::live_conversation(&engine, &cwd, since_ms, resumed.as_deref(), &taken)
            }
        }
    }
}

#[tauri::command]
async fn resume_ticket(state: State<'_, DesktopState>, session: String) -> Result<Option<Value>, String> {
    let found = state.sessions.lock().unwrap().get(&session).cloned();
    let Some(found) = found else { return Ok(None) };
    let lookup = Lookup::of(&state, &found);
    let Some(id) = off_main(move || Ok(lookup.run())).await? else { return Ok(None) };
    Ok(history::resume_args(&found.kind, &id).map(|_| serde_json::json!({"id":id, "cwd":found.cwd})))
}

fn sleep_conversation(state: &DesktopState, session: &Session) -> Option<String> {
    Lookup::of(state, session).run()
}

#[tauri::command]
async fn session_memory(state: State<'_, DesktopState>) -> Result<HashMap<String, SessionMemory>, String> {
    let sessions: Vec<Session> = state.sessions.lock().unwrap().values().cloned().collect();
    let roots: Vec<(Session, Option<u32>)> = {
        let terminals = state.terminals.lock().unwrap();
        sessions
            .into_iter()
            .map(|session| {
                let pid = terminals.pid(&session.terminal_id);
                (session, pid)
            })
            .collect()
    };
    let awake: Vec<Session> = roots.iter().map(|(session, _)| session.clone()).collect();
    let sleepable: HashSet<String> = awake
        .iter()
        .filter(|session| can_sleep(&state, session, &awake) && !holds_work(&state, session))
        .map(|session| session.id.clone())
        .collect();
    off_main(move || {
        let pids: Vec<u32> = roots.iter().filter_map(|(_, pid)| *pid).collect();
        let (bytes, busy) = panel_terminal::inspect_trees(&pids);
        Ok(roots
            .into_iter()
            .map(|(session, pid)| {
                let memory = SessionMemory {
                    bytes: pid.and_then(|pid| bytes.get(&pid).copied()),
                    can_sleep: sleepable.contains(&session.id)
                        && busy.as_ref().is_some_and(|busy| !pid.is_some_and(|pid| busy.contains(&pid))),
                };
                (session.id, memory)
            })
            .collect())
    })
    .await
}

#[tauri::command]
async fn sleep_session(state: State<'_, DesktopState>, session: String) -> Result<(), String> {
    let Some(found) = state.sessions.lock().unwrap().get(&session).cloned() else {
        return Err("That terminal is already closed.".into());
    };
    let lookup = Lookup::of(&state, &found);
    let Some(conversation) = off_main(move || Ok(lookup.run())).await? else {
        return Err(format!(
            "Panel cannot find which {} conversation this is, so it stays awake. A fresh one with \
             no prompt yet has nothing to resume.",
            found.kind
        ));
    };
    // An agent with no Panel hooks never says it is working, so its own record has to.
    if !state.ingress.statuses().contains_key(&found.instance) {
        let (engine, id) = (kind_program(&found.kind).0.to_string(), conversation.clone());
        if off_main(move || Ok(history::ending(&engine, &id) == history::Ending::Open)).await? {
            return Err("It is in the middle of a turn, so it stays awake. Close its tab to end it.".into());
        }
    }
    let pid = state.terminals.lock().unwrap().pid(&found.terminal_id);
    if off_main(move || Ok(pid.is_some_and(panel_terminal::tool_running))).await? {
        return Err("A command still runs in this agent, so it stays awake. Close its tab to end it.".into());
    }
    if holds_work(&state, &found) {
        return Err("It holds words you have not sent, or a job it left running, so it stays awake.".into());
    }
    let screen = state.terminals.lock().unwrap().screen(&found.terminal_id).unwrap_or_default();
    if state.sessions.lock().unwrap().remove(&session).is_none() {
        return Ok(()); // closed while we looked
    }
    state.sleeping.lock().unwrap().insert(
        session,
        Sleeper {
            session: found.clone(),
            conversation,
            screen,
        },
    );
    end_session(&state, found).await
}

/// Words typed and not sent, or a background job or timer its last turn left running.
fn holds_work(state: &DesktopState, session: &Session) -> bool {
    state.terminals.lock().unwrap().has_unsent_input(&session.terminal_id)
        || state.ingress.left_running(&session.instance) == Some(true)
}

/// How long a finished agent's tab stays after its last sign of life. None is for ever.
fn finished_grace(ending: history::Ending, exited: bool) -> Option<std::time::Duration> {
    use history::Ending::{Asked, Open, Over, Unknown};
    let minutes = match ending {
        Open | Over { left_running: true, .. } | Asked { left_running: true } => return None,
        // Kept for ever, unanswered questions piled up as tabs: 14 of 27 on 2026-12-25. History reopens the conversation.
        Asked { .. } => 180,
        Over { .. } if exited => 1,
        Over { reported: true, .. } => 10,
        Over { .. } => 30,
        Unknown if exited => 30,
        Unknown => return None,
    };
    Some(std::time::Duration::from_secs(minutes * 60))
}

fn is_top_chat(title: &str) -> bool {
    title.eq_ignore_ascii_case("top chat")
}

/// Whether a newer top chat took over from one launched at `since`, None when it is asleep. The
/// newest awake one always stays; the ones before it close like any other agent.
fn replaced(since: Option<i64>, awake: &[i64]) -> bool {
    awake.iter().any(|other| since.is_none_or(|since| *other > since))
}

/// Close an agent's tab if its work is finished and it has been quiet for long enough. Answers
/// whether it closed, and the ticket that reopens the conversation. Any doubt leaves it open.
#[tauri::command]
async fn close_finished(state: State<'_, DesktopState>, session: String, quiet_ms: u64) -> Result<Value, String> {
    let kept = || Ok(serde_json::json!({"closed": false}));
    let sleeper = state.sleeping.lock().unwrap().get(&session).cloned();
    let live = state.sessions.lock().unwrap().get(&session).cloned();
    let Some(found) = live.clone().or_else(|| sleeper.as_ref().map(|sleeper| sleeper.session.clone())) else {
        return kept();
    };
    let agent = !matches!(found.kind.as_str(), "shell" | "sim" | TASK_KIND | fleet_tabs::KIND);
    if !agent || found.project == CPO_ID {
        return kept();
    }
    if is_top_chat(&found.title) {
        let since = live.as_ref().map(|live| live.launched_ms);
        let awake: Vec<i64> = state
            .sessions
            .lock()
            .unwrap()
            .values()
            .filter(|other| other.id != session && is_top_chat(&other.title))
            .map(|other| other.launched_ms)
            .collect();
        if !replaced(since, &awake) {
            return kept();
        }
    }
    let (exited, pid) = match &live {
        Some(live) => {
            let mut terminals = state.terminals.lock().unwrap();
            (!terminals.is_running(&live.terminal_id), terminals.pid(&live.terminal_id))
        }
        None => (false, None),
    };
    let lookup = match (&live, &sleeper) {
        (Some(live), _) => Lookup::of(&state, live),
        (None, Some(sleeper)) => Lookup::Known(sleeper.conversation.clone()),
        (None, None) => Lookup::Nothing,
    };
    let kind = found.kind.clone();
    // Claude names its conversation at the next prompt, so until then it is the one it was opened
    // on. The others are looked up, and no answer there means it could be another one by now.
    let resumed = found.resumed.clone().filter(|_| kind_program(&kind).0 == "claude");
    let (conversation, ending, busy) = off_main(move || {
        let conversation = lookup.run().or(resumed);
        let ending = conversation
            .as_deref()
            .map_or(history::Ending::Unknown, |id| history::ending(kind_program(&kind).0, id));
        let busy = !exited && pid.is_some_and(panel_terminal::tool_running);
        Ok((conversation, ending, busy))
    })
    .await?;
    // What the agent said when its turn ended here beats what its record leaves open.
    let ending = match (ending, state.ingress.left_running(&found.instance)) {
        (history::Ending::Over { reported, .. }, Some(left_running)) if live.is_some() => {
            history::Ending::Over { reported, left_running }
        }
        (history::Ending::Asked { .. }, Some(left_running)) if live.is_some() => history::Ending::Asked { left_running },
        (ending, _) => ending,
    };
    let due = finished_grace(ending, exited).is_some_and(|grace| u128::from(quiet_ms) >= grace.as_millis());
    if !due || busy {
        return kept();
    }
    if live.is_some() {
        let mid_turn = state.ingress.statuses().get(&found.instance).is_some_and(|status| status["status"] != "done");
        if !exited && (mid_turn || holds_work(&state, &found)) {
            return kept();
        }
        if state.sessions.lock().unwrap().remove(&session).is_none() {
            return kept();
        }
        end_session(&state, found.clone()).await?;
    } else if state.sleeping.lock().unwrap().remove(&session).is_none() {
        return kept(); // woken while we looked
    }
    let ticket = conversation
        .filter(|id| resume_into(&found.kind, id).is_some())
        .map(|id| serde_json::json!({"id": id, "cwd": found.cwd}));
    Ok(serde_json::json!({"closed": true, "ticket": ticket}))
}

#[tauri::command]
async fn wake_session(
    app: AppHandle,
    state: State<'_, DesktopState>,
    session: String,
    cols: u16,
    rows: u16,
) -> Result<Session, String> {
    let Some(sleeper) = state.sleeping.lock().unwrap().get(&session).cloned() else {
        return Err("That terminal is not asleep.".into());
    };
    let Some(resume) = resume_into(&sleeper.session.kind, &sleeper.conversation) else {
        return Err(format!("Panel cannot resume a {} session.", sleeper.session.kind));
    };
    if let Some(open) = state.ingress.conversations().into_iter().find(|(_, held)| *held == sleeper.conversation) {
        return Err(format!("That conversation is already open in terminal {}.", open.0));
    }
    let Sleeper { session: slept, conversation: sleeper_conversation, .. } = sleeper;
    let woke = open_session(
        app,
        state.clone(),
        slept.project,
        slept.kind,
        cols,
        rows,
        Some(slept.cwd.to_string_lossy().into_owned()),
        Reopen {
            id: Some(session.clone()),
            resume,
            title: Some(slept.title),
            conversation: Some(sleeper_conversation),
            ..Reopen::default()
        },
    )
    .await?;
    state.sleeping.lock().unwrap().remove(&session);
    Ok(woke)
}

#[tauri::command]
fn write_terminal(
    state: State<'_, DesktopState>,
    terminal_id: String,
    data: String,
) -> Result<(), String> {
    state
        .terminals
        .lock()
        .unwrap()
        .write(&terminal_id, &data)
        .map_err(|error| error.to_string())
}

fn clear_terminal(app: &tauri::AppHandle, instance: &str, pid: u32, follow: String) -> bool {
    let Some(state) = app.try_state::<DesktopState>() else {
        return false;
    };
    let Some((terminal_id, guard, _)) = own_terminal(&state, instance, pid) else {
        return false;
    };
    let app = app.clone();
    std::thread::spawn(move || {
        let state = app.state::<DesktopState>();
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        pause(1500);
        for (text, wait) in [("/clear", 300), ("\r", 1500), (follow.as_str(), 300), ("\r", 0)] {
            let mut terminals = state.terminals.lock().unwrap();
            if guard.is_some_and(|pid| terminals.foreground_pid(&terminal_id) != Some(pid)) {
                eprintln!("panel clear: claude {guard:?} left terminal {terminal_id}, stopped typing");
                return;
            }
            if let Err(error) = terminals.write(&terminal_id, text) {
                eprintln!("panel clear: write to terminal {terminal_id} failed: {error}");
                return;
            }
            drop(terminals);
            pause(wait);
        }
    });
    true
}

fn own_terminal(state: &DesktopState, instance: &str, pid: u32) -> Option<(String, Option<u32>, String)> {
    let launched = (!instance.is_empty())
        .then(|| {
            state
                .sessions
                .lock()
                .unwrap()
                .values()
                .find(|session| session.instance == instance)
                .map(|session| (session.terminal_id.clone(), None, session.kind.clone()))
        })
        .flatten();
    launched.or_else(|| {
        let terminal_id = (pid > 1).then(|| state.terminals.lock().unwrap().holding(pid)).flatten()?;
        Some((terminal_id, Some(pid), String::new()))
    })
}

const SESSION_OPENED_EVENT: &str = "panel-session-opened";

fn session_request(app: &AppHandle, op: &str, body: &Value) -> Value {
    let text = |key: &str| Some(body[key].as_str().unwrap_or_default().trim().to_string()).filter(|text| !text.is_empty());
    let state = app.state::<DesktopState>();
    if op == "rc" {
        let pid = body["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0);
        return remote_control(&state, &text("instance").unwrap_or_default(), pid);
    }
    let kind = text("kind").unwrap_or_else(|| "claude".into());
    let cwd = text("cwd");
    let project = text("project")
        .or_else(|| cwd.as_deref().and_then(project_holding))
        .unwrap_or_else(|| MAIN_ID.into());
    let rc = body["remote_control"].as_bool().unwrap_or(false);
    let mut lead: Vec<String> = body["prompt"].as_str().map(|prompt| vec![prompt.to_string()]).unwrap_or_default();
    if rc {
        lead.extend(["--remote-control".into(), text("title").unwrap_or_else(|| project.clone())]);
    }
    lead.extend(body["args"].as_array().into_iter().flatten().filter_map(|arg| arg.as_str().map(String::from)));
    let env = body["env"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_string())))
        .collect();
    let reopen = Reopen { title: text("title"), resume: lead, env, ..Reopen::default() };
    let opened = tauri::async_runtime::block_on(open_session(
        app.clone(), app.state::<DesktopState>(), project, kind, 120, 34, cwd, reopen));
    let session = match opened {
        Ok(session) => session,
        Err(error) => return serde_json::json!({"error": error}),
    };
    let mut reply = serde_json::json!({"ok": true, "id": session.id, "project": session.project, "title": session.title});
    let terminal_id = session.terminal_id.clone();
    let _ = app.emit(SESSION_OPENED_EVENT, RestoredSession { session, screen: String::new(), asleep: false });
    if rc {
        reply["url"] = serde_json::json!(rc_link(&state, &terminal_id, None, 30_000).0);
    }
    reply
}

fn project_holding(path: &str) -> Option<String> {
    let path = Path::new(path);
    all_projects()
        .into_iter()
        .filter(|project| project.exists && project.role != ProjectRole::Collection && path.starts_with(&project.path))
        .max_by_key(|project| project.path.components().count())
        .map(|project| project.id)
}

fn remote_control(state: &DesktopState, instance: &str, pid: u32) -> Value {
    let Some((terminal_id, guard, kind)) = own_terminal(state, instance, pid) else {
        return serde_json::json!({"error": "no live Panel terminal runs that instance or pid"});
    };
    if !kind.is_empty() && kind != "claude" {
        return serde_json::json!({"error": format!("Remote Control is a claude command, and this session runs {kind}")});
    }
    let write = |keys: &str| {
        let mut terminals = state.terminals.lock().unwrap();
        guard.is_none_or(|pid| terminals.foreground_pid(&terminal_id) == Some(pid))
            && terminals.write(&terminal_id, keys).is_ok()
    };
    let typed = write("/remote-control") && {
        std::thread::sleep(std::time::Duration::from_millis(300));
        write("\r")
    };
    if !typed {
        return serde_json::json!({"error": "the terminal stopped running claude"});
    }
    let (url, menu) = rc_link(state, &terminal_id, Some("remote-control"), 10_000);
    if menu {
        write("\r");
    }
    serde_json::json!({"ok": true, "url": url})
}

fn rc_link(state: &DesktopState, terminal_id: &str, since: Option<&str>, ms: u64) -> (Option<String>, bool) {
    const LINK: &str = "https://claude.ai/code/session_";
    let read = || {
        let screen = state.terminals.lock().unwrap().screen(terminal_id).unwrap_or_default();
        match since.and_then(|marker| screen.rfind(marker)) {
            Some(at) => screen[at..].to_string(),
            None => screen,
        }
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    loop {
        let tail = read();
        let id = tail.rfind(LINK).map(|at| {
            tail[at + LINK.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect::<String>()
        });
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            std::thread::sleep(std::time::Duration::from_millis(400));
            return (Some(format!("{LINK}{id}")), read().contains("Esc to continue"));
        }
        if std::time::Instant::now() >= deadline {
            return (None, false);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

#[tauri::command]
async fn save_pasted_file(
    data: String,
    name: Option<String>,
    ext: String,
) -> Result<String, String> {
    off_main(move || save_pasted_file_now(data, name, ext)).await
}

fn save_pasted_file_now(
    data: String,
    name: Option<String>,
    ext: String,
) -> Result<String, String> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.as_bytes())
        .map_err(|error| error.to_string())?;
    let dir = std::env::temp_dir().join("panel-paste");
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    let safe = |value: &str, cap: usize| -> String {
        value
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or("")
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                    c
                } else {
                    '-'
                }
            })
            .take(cap)
            .collect()
    };
    let suffix: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let suffix = if suffix.is_empty() {
        "bin".to_string()
    } else {
        suffix.to_lowercase()
    };
    let id = uuid_v4();
    let short = &id[..8.min(id.len())];
    let cleaned = name.as_deref().map(|n| safe(n, 60)).unwrap_or_default();
    let cleaned = cleaned.trim_matches(['-', '.']).to_string();
    let file = match cleaned.rsplit_once('.') {
        Some((stem, tail)) if !stem.is_empty() && !tail.is_empty() => {
            format!("{stem}-{short}.{tail}")
        }
        _ if !cleaned.is_empty() => format!("{cleaned}-{short}.{suffix}"),
        _ => format!("paste-{short}.{suffix}"),
    };
    let path = dir.join(file);
    std::fs::write(&path, bytes).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

#[tauri::command]
fn resize_terminal(
    state: State<'_, DesktopState>,
    terminal_id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state
        .terminals
        .lock()
        .unwrap()
        .resize(&terminal_id, cols, rows)
        .map_err(|error| error.to_string())
}

#[tauri::command]
async fn close_terminal(state: State<'_, DesktopState>, terminal_id: String) -> Result<(), String> {
    let closing = state.terminals.lock().unwrap().take(&terminal_id);
    if let Some(closing) = closing {
        off_main(move || Ok(closing.end())).await?;
    }
    Ok(())
}

#[tauri::command]
async fn start_sim(
    app: AppHandle,
    state: State<'_, DesktopState>,
    project: String,
    device: Option<String>,
    allow_extra: Option<bool>,
    extra_instance: Option<bool>,
    restart: Option<bool>,
    fresh: Option<bool>,
    cols: u16,
    rows: u16,
) -> Result<SimStart, String> {
    let id = project.clone();
    let found = off_main(move || find_project(&id)).await?;
    if found.role == ProjectRole::Collection {
        return Err(format!("project {} is a collection", found.id));
    }
    if !found.exists {
        return Err(format!(
            "project folder is missing: {}",
            found.path.display()
        ));
    }
    let allow_extra = allow_extra.unwrap_or(false);
    let extra_instance = extra_instance.unwrap_or(false);
    let restart = restart.unwrap_or(false);
    let fresh = fresh.unwrap_or(false);
    let cap = max_sims();

    let mut pinned: Option<String> = None;
    let mut inherited: Option<(String, String)> = None;
    if !extra_instance {
        let live = state
            .sims
            .lock()
            .unwrap()
            .iter()
            .find(|(_, meta)| meta.project == project)
            .map(|(session_id, meta)| {
                (
                    session_id.clone(),
                    meta.kind,
                    meta.device.clone(),
                    meta.device_id.clone(),
                    meta.address.clone(),
                )
            });
        if let Some((session_id, run_kind, device_name, device_id, address)) = live {
            let existing = state.sessions.lock().unwrap().get(&session_id).cloned();
            match existing {
                Some(session) if restart => {
                    let terminal_id = session.terminal_id.clone();
                    let meta = state.sims.lock().unwrap().remove(&session_id);
                    let closing = state.terminals.lock().unwrap().take(&terminal_id);
                    let ended = match closing {
                        Some(closing) => off_main(move || Ok(closing.end())).await,
                        None => Ok(()),
                    };
                    if let Some(meta) = meta {
                        leases::release_owner(&meta.owner);
                        if meta.booted_by_us && !meta.device_id.is_empty() {
                            if ended.is_err() {
                                release_device(&meta.address, &meta.device_id);
                            } else {
                                inherited = Some((meta.address, meta.device_id));
                            }
                        }
                    }
                    ended?;
                    state.sessions.lock().unwrap().remove(&session_id);
                    event_sink(&app)(sim::status_event(
                        &project,
                        &session_id,
                        &device_name,
                        &address,
                        run_kind,
                        "stopped",
                        None,
                        &terminal_id,
                    ));
                    pinned = Some(address);
                }
                Some(session) => {
                    if !device_id.is_empty() {
                        focus_target(&address);
                    }
                    let root = found.path.clone();
                    let kind =
                        off_main(move || Ok(sim::kind_of(&root).unwrap_or("flutter").to_string()))
                            .await?;
                    return Ok(SimStart {
                        session,
                        adopted: true,
                        device: device_name,
                        address,
                        kind,
                    });
                }
                None => {
                    if let Some(meta) = state.sims.lock().unwrap().remove(&session_id) {
                        leases::release_owner(&meta.owner);
                    }
                }
            }
        }
    }

    let owner = if extra_instance {
        format!("{project}#{}", &uuid_v4()[..8])
    } else {
        project.clone()
    };

    let root = found.path.clone();
    let wanted = device.or(pinned);
    let owner_for_pick = owner.clone();
    let (mut target, kind) = off_main(move || {
        let kind = sim::kind_of(&root).ok_or_else(|| {
            "not a Flutter, native iOS, native Android, or Godot project".to_string()
        })?;
        let families = targets::families_for(&root, kind);
        let target = match wanted {
            Some(address) => {
                if !families.contains(&targets::family_of(&address).as_str()) {
                    return Err(format!("this project cannot run on {}", targets::family_of(&address)));
                }
                targets::resolve(&root, &address, &owner_for_pick)?
            }
            None => auto_target(
                &root,
                kind,
                &families,
                &owner_for_pick,
                extra_instance,
                allow_extra,
                cap,
            )?,
        };
        Ok::<_, String>((target, kind))
    })
    .await?;

    let inherited = match inherited {
        Some((address, _)) if address == target.id => true,
        Some((address, device_id)) => {
            let still_used = state
                .sims
                .lock()
                .unwrap()
                .values()
                .any(|other| other.device_id == device_id);
            if !still_used {
                release_device(&address, &device_id);
            }
            false
        }
        None => false,
    };
    let booted_by_us = inherited || (boots_devices(&target.family) && !target.booted);

    leases::take(
        &target.id,
        &owner,
        "interactive",
        &target.family,
        &target.name,
        booted_by_us,
    )?;

    let boot = match target.family.as_str() {
        "iphone" | "ipad" => {
            let udid = target.device.clone();
            off_main(move || sim::ensure_booted(&udid))
                .await
                .map(|()| None)
        }
        "android" => {
            let address = target.id.clone();
            off_main(move || android::boot(&address)).await.map(Some)
        }
        _ => Ok(None),
    };
    match boot {
        Ok(Some(serial)) => target.device = serial,
        Ok(None) => {}
        Err(error) => {
            abandon_start(&owner, booted_by_us, &target.id, &target.device);
            return Err(error);
        }
    }

    if fresh && matches!(target.family.as_str(), "iphone" | "ipad") {
        let root = found.path.clone();
        let udid = target.device.clone();
        let _ = off_main(move || {
            sim::uninstall_app(&udid, &root);
            Ok::<_, String>(())
        })
        .await;
    }

    let plan_root = found.path.clone();
    let plan_device = target.device.clone();
    let plan_family = target.family.clone();
    let run = match off_main(move || sim::plan(&plan_root, &plan_device, &plan_family)).await {
        Ok(run) => run,
        Err(error) => {
            abandon_start(&owner, booted_by_us, &target.id, &target.device);
            return Err(error);
        }
    };


    let session_id = uuid_v4();
    let run_kind = run.kind;
    let device_name = target.name.clone();
    let _ = kind;
    let serve_url = if target.family == "localhost" {
        let root = found.path.clone();
        off_main(move || Ok(sim::server_spec(&root).map(|spec| sim::server_url(&spec)))).await?
    } else {
        None
    };

    let term_app = app.clone();
    let status_sink = event_sink(&app);
    let sims = state.sims.clone();
    let proj = project.clone();
    let sid = session_id.clone();
    let startup_output = Arc::new(Mutex::new((false, Vec::<TerminalChunk>::new())));
    let sink_startup_output = startup_output.clone();
    let raised = Arc::new(AtomicBool::new(false));
    let sink_url = serve_url.clone();
    let sink_address = target.id.clone();
    let sink: TerminalSink = Arc::new(move |chunk: TerminalChunk| {
        {
            let mut startup = sink_startup_output.lock().unwrap();
            if !startup.0 {
                startup.1.push(chunk);
                return;
            }
        }
        let data = chunk.data.clone();
        let tid = chunk.terminal_id.clone();
        let closed = chunk.closed;
        let _ = term_app.emit(RUN_OUTPUT_EVENT, chunk);
        if closed {
            let gone = sims.lock().ok().and_then(|mut map| map.remove(&sid));
            if let Some(meta) = gone {
                status_sink(sim::status_event(
                    &proj,
                    &sid,
                    &meta.device,
                    &meta.address,
                    run_kind,
                    "stopped",
                    None,
                    &tid,
                ));
                leases::release_owner(&meta.owner);
                let still_used = sims
                    .lock()
                    .map(|map| map.values().any(|other| other.device_id == meta.device_id))
                    .unwrap_or(false);
                if meta.booted_by_us && !still_used {
                    release_device(&meta.address, &meta.device_id);
                }
            }
            return;
        }
        if let Some((next, ms)) = sim::parse_status(&data) {
            if next == "running" && !raised.swap(true, Ordering::SeqCst) {
                if let Some(url) = sink_url.as_deref() {
                    open_url(url);
                } else {
                    focus_target(&sink_address);
                }
            }
            status_sink(sim::status_event(
                &proj,
                &sid,
                &device_name,
                &sink_address,
                run_kind,
                next,
                ms,
                &tid,
            ));
        }
    });

    let spec = SpawnSpec::shell(&run.cwd, cols, rows)
        .run(run.program.clone(), run.args.clone())
        .answering_cursor_query();
    let spawned = state.terminals.lock().unwrap().spawn(spec, sink.clone());
    let terminal_id = match spawned {
        Ok(terminal_id) => terminal_id,
        Err(error) => {
            abandon_start(&owner, booted_by_us, &target.id, &target.device);
            return Err(error.to_string());
        }
    };

    state.sims.lock().unwrap().insert(
        session_id.clone(),
        sim::SimMeta {
            project: project.clone(),
            kind: run_kind,
            device: target.name.clone(),
            device_id: if boots_devices(&target.family) {
                target.device.clone()
            } else {
                String::new()
            },
            address: target.id.clone(),
            owner: owner.clone(),
            booted_by_us,
        },
    );

    let seat = 1 + state
        .sims
        .lock()
        .unwrap()
        .iter()
        .filter(|(id, meta)| meta.project == project && id.as_str() != session_id.as_str())
        .count();
    let title = if seat == 1 {
        "sim".to_string()
    } else {
        format!("sim {seat}")
    };

    let session = Session {
        id: session_id,
        project: project.clone(),
        kind: "sim".to_string(),
        title,
        terminal_id,
        cwd: run.cwd.clone(),
        instance: String::new(),
        launched_ms: history::now_ms(),
        resumed: None,
    };
    state
        .sessions
        .lock()
        .unwrap()
        .insert(session.id.clone(), session.clone());

    event_sink(&app)(sim::status_event(
        &project,
        &session.id,
        &target.name,
        &target.id,
        run_kind,
        "launching",
        None,
        &session.terminal_id,
    ));

    let buffered = {
        let mut startup = startup_output.lock().unwrap();
        startup.0 = true;
        std::mem::take(&mut startup.1)
    };
    for chunk in buffered {
        sink(chunk);
    }
    Ok(SimStart {
        session,
        adopted: false,
        device: target.name,
        address: target.id,
        kind: run_kind.to_string(),
    })
}

fn abandon_start(owner: &str, booted_by_us: bool, address: &str, device_id: &str) {
    leases::release_owner(owner);
    if booted_by_us {
        release_device(address, device_id);
    }
}

fn boots_devices(family: &str) -> bool {
    matches!(family, "iphone" | "ipad" | "android")
}

fn focus_target(address: &str) {
    match targets::family_of(address).as_str() {
        "iphone" | "ipad" => {
            sim::focus_simulator(address.split_once(':').map(|(_, udid)| udid).unwrap_or(""))
        }
        "android" if android::is_emulator_address(address) => android::focus(),
        _ => {}
    }
}

fn release_device(address: &str, device_id: &str) {
    match targets::family_of(address).as_str() {
        "iphone" | "ipad" => sim::shutdown_device(device_id),
        "android" => android::shutdown(device_id),
        _ => {}
    }
}

#[derive(serde::Serialize)]
struct SimStart {
    session: Session,
    adopted: bool,
    device: String,
    address: String,
    kind: String,
}

fn auto_target(
    root: &std::path::Path,
    kind: &str,
    families: &[&'static str],
    owner: &str,
    extra_instance: bool,
    allow_extra: bool,
    cap: usize,
) -> Result<targets::Target, String> {
    let home_family = families.first().copied().unwrap_or("iphone");
    if home_family == "localhost" {
        return targets::resolve(root, "localhost", owner);
    }
    if !extra_instance {
        if let Some(candidate) = targets::owned_for(root, kind, owner) {
            return Ok(candidate);
        }
    }
    if let Some(free) = targets::free_in_family(home_family, owner) {
        let costs_a_seat = !free.booted && virtual_device(&free.id);
        if costs_a_seat && !allow_extra {
            capacity_check(cap)?;
        }
        return Ok(free);
    }
    if !matches!(home_family, "iphone" | "ipad") {
        if home_family == "android" && targets::android_devices().is_empty() {
            return Err(
                "no Android device or emulator is available — plug a phone in, or create an AVD \
                 in Android Studio's Device Manager"
                    .to_string(),
            );
        }
        return Err(format!("{home_family} is already in use"));
    }
    if !allow_extra {
        capacity_check(cap)?;
    }
    let device = sim::clone_device()?;
    Ok(targets::Target {
        id: format!("{home_family}:{}", device.udid),
        family: home_family.to_string(),
        name: device.name.clone(),
        runtime: device.runtime.clone(),
        booted: device.booted,
        device: device.udid,
        held_by: None,
        held_kind: None,
        owns: false,
    })
}

fn virtual_device(address: &str) -> bool {
    match targets::family_of(address).as_str() {
        "iphone" | "ipad" => true,
        "android" => android::is_emulator_address(address),
        _ => false,
    }
}

fn capacity_check(cap: usize) -> Result<(), String> {
    let held = leases::held();
    let leased = held.keys().filter(|address| virtual_device(address)).count();
    let idle = targets::idle_simulators(&sim::list_devices(), &held).len();
    if leased + idle >= cap {
        return Err(format!("SIM_CAPACITY|{}|{cap}|{idle}", leased + idle));
    }
    Ok(())
}

fn max_sims() -> usize {
    std::env::var("PANEL_MAX_SIMS")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(4)
}

#[tauri::command]
async fn close_idle_sims() -> Result<usize, String> {
    off_main(|| {
        let idle = targets::idle_simulators(&sim::list_devices(), &leases::held());
        let closing: Vec<_> = idle
            .into_iter()
            .map(|device| {
                std::thread::spawn(move || {
                    let still_idle = targets::idle_simulators(
                        std::slice::from_ref(&device),
                        &leases::held(),
                    );
                    if still_idle.is_empty() {
                        return false;
                    }
                    sim::shutdown_device_now(&device.udid);
                    true
                })
            })
            .collect();
        Ok(closing
            .into_iter()
            .filter_map(|thread| thread.join().ok())
            .filter(|closed| *closed)
            .count())
    })
    .await
}

#[tauri::command]
async fn list_simulators() -> Result<Vec<sim::SimDevice>, String> {
    off_main(|| Ok(sim::list_devices())).await
}

#[tauri::command]
async fn device_leases() -> Result<std::collections::BTreeMap<String, leases::Lease>, String> {
    off_main(|| Ok(leases::held())).await
}

#[tauri::command]
async fn android_targets() -> Result<Vec<targets::Target>, String> {
    off_main(|| Ok(targets::android_devices())).await
}

#[tauri::command]
async fn ios_targets() -> Result<Vec<targets::Target>, String> {
    off_main(|| Ok(targets::ios_devices())).await
}

#[derive(serde::Serialize)]
struct SimTarget {
    project: String,
    kind: String,
    device: String,
    #[serde(rename = "androidDevice")]
    android_device: String,
    families: Vec<String>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct RunInventory {
    devices: Vec<sim::SimDevice>,
    leases: std::collections::BTreeMap<String, leases::Lease>,
    android_devices: Vec<targets::Target>,
    targets: Vec<SimTarget>,
    idle: Vec<String>,
}

fn sim_targets_from(
    devices: &[sim::SimDevice],
    android_targets: &[targets::Target],
) -> Vec<SimTarget> {
    let installed: Vec<(String, std::collections::HashSet<String>)> = android_targets
        .iter()
        .filter(|target| target.booted && !target.device.is_empty())
        .map(|target| (target.id.clone(), android::packages(&target.device)))
        .collect();
    let runnable: Vec<_> = all_projects()
        .into_iter()
        .filter(|project| project.exists && project.role == ProjectRole::Leaf)
        .filter_map(|project| {
            let kind = sim::kind_of(&project.path)?;
            let families = targets::families_for(&project.path, kind);
            let ios_bundle = families
                .iter()
                .any(|family| matches!(*family, "iphone" | "ipad"))
                .then(|| sim::bundle_id(&project.path))
                .flatten();
            let android_package = families
                .contains(&"android")
                .then(|| android::application_id(&project.path))
                .flatten();
            Some((
                project.id,
                kind.to_string(),
                families.into_iter().map(str::to_string).collect::<Vec<_>>(),
                ios_bundle,
                android_package,
            ))
        })
        .collect();
    let bundles = runnable
        .iter()
        .filter_map(|(_, _, _, bundle, _)| bundle.clone())
        .collect();
    let owners = sim::device_owners(devices, &bundles);

    runnable
        .into_iter()
        .map(|(project, kind, families, ios_bundle, android_package)| {
            let device = ios_bundle
                .and_then(|bundle| owners.get(&bundle))
                .map(|device| device.name.clone())
                .unwrap_or_default();
            let android_device = android_package
                .and_then(|package| {
                    installed
                        .iter()
                        .find(|(_, packages)| packages.contains(&package))
                        .map(|(address, _)| address.clone())
                })
                .unwrap_or_default();
            SimTarget {
                project,
                kind,
                device,
                android_device,
                families,
            }
        })
        .collect()
}

#[tauri::command]
async fn run_inventory() -> Result<RunInventory, String> {
    off_main(|| {
        let (devices, android_devices) = std::thread::scope(|s| {
            let h_sim = s.spawn(sim::list_devices);
            let h_and = s.spawn(targets::android_devices);
            (
                h_sim.join().unwrap_or_default(),
                h_and.join().unwrap_or_default(),
            )
        });
        let targets = sim_targets_from(&devices, &android_devices);
        let leases = leases::held();
        let idle = targets::idle_simulators(&devices, &leases)
            .into_iter()
            .map(|device| device.udid)
            .collect();
        Ok(RunInventory {
            devices,
            leases,
            android_devices,
            targets,
            idle,
        })
    })
    .await
}

#[tauri::command]
async fn sim_targets() -> Result<Vec<SimTarget>, String> {
    off_main(move || {
        let devices = sim::list_devices();
        let android_devices = targets::android_devices();
        Ok(sim_targets_from(&devices, &android_devices))
    })
    .await
}

#[tauri::command]
fn sim_focus(address: Option<String>) {
    match address {
        Some(address) if !address.is_empty() => focus_target(&address),
        _ => sim::focus_simulator(""),
    }
}

fn open_url(url: &str) {
    if !url.starts_with("http://localhost:") && !url.starts_with("http://127.0.0.1:") {
        return;
    }
    let url = url.to_string();
    std::thread::spawn(move || {
        let _ = platform::open(&url).status();
    });
}

fn web_link(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    rest.is_some_and(|host| !host.is_empty())
        && url.len() <= 4096
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

#[tauri::command]
async fn clipboard_text() -> Result<String, String> {
    off_main(|| {
        let out = crate::platform::command("pbpaste")
            .output()
            .map_err(|error| format!("could not read the clipboard: {error}"))?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    })
    .await
}

#[tauri::command]
fn open_link(url: String) -> Result<(), String> {
    if !web_link(&url) {
        return Err("Only web links open from here.".into());
    }
    std::thread::spawn(move || {
        let _ = platform::open(&url).status();
    });
    Ok(())
}

#[tauri::command]
async fn open_server(project: String) -> Result<(), String> {
    let found = off_main(move || find_project(&project)).await?;
    let spec = off_main(move || Ok(sim::server_spec(&found.path))).await?;
    let spec = spec.ok_or_else(|| "this project has no server block in appgea.json".to_string())?;
    open_url(&sim::server_url(&spec));
    Ok(())
}

#[tauri::command]
async fn made_entries(project: String, paths: Vec<String>) -> Result<Vec<made::Made>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        Ok(paths
            .iter()
            .filter_map(|path| confine(&root, path).ok())
            .filter_map(|file| made::describe(&project, &file))
            .collect())
    })
    .await
}

#[tauri::command]
async fn open_media(project: String, path: String) -> Result<(), String> {
    off_main(move || {
        let file = confine(&find_project(&project)?.path, &path)?;
        if !file.is_file() {
            return Err(format!("not a file: {}", file.display()));
        }
        #[cfg(target_os = "macos")]
        let mut command = crate::platform::command("open");
        #[cfg(target_os = "windows")]
        let mut command = crate::platform::command("explorer");
        #[cfg(all(unix, not(target_os = "macos")))]
        let mut command = crate::platform::command("xdg-open");
        command
            .arg(&file)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
fn cancel_shutdown(state: State<'_, DesktopState>) {
    state.shutdown_prompt_pending.store(false, Ordering::SeqCst);
}

#[tauri::command]
async fn shutdown_panel(app: AppHandle, state: State<'_, DesktopState>) -> Result<(), String> {
    state.wall_live.store(false, Ordering::SeqCst);
    save_wall(&app, &state);
    let sessions: Vec<Session> = state.sessions.lock().unwrap().values().cloned().collect();
    for session in &sessions {
        if !session.instance.is_empty() {
            state.ingress.unregister_agent(&session.instance);
        }
    }
    let closing: Vec<_> = {
        let mut terminals = state.terminals.lock().unwrap();
        sessions
            .iter()
            .filter_map(|session| terminals.take(&session.terminal_id))
            .collect()
    };
    off_main(move || {
        let ending: Vec<_> = closing
            .into_iter()
            .map(|closing| std::thread::spawn(move || closing.end()))
            .collect();
        for thread in ending {
            let _ = thread.join();
        }
        Ok(())
    })
    .await?;
    state.sessions.lock().unwrap().clear();

    let debugger = state.debugger.clone();
    off_main(move || debugger.stop_all()).await?;

    let devices: Vec<(String, String)> = {
        let mut sims = state.sims.lock().unwrap();
        let mut owed: Vec<(String, String)> = sims
            .values()
            .filter(|meta| meta.booted_by_us && !meta.device_id.is_empty())
            .map(|meta| (meta.address.clone(), meta.device_id.clone()))
            .collect();
        sims.clear();
        owed.sort();
        owed.dedup();
        owed
    };
    if !devices.is_empty() {
        off_main(move || {
            for (address, device_id) in devices {
                match targets::family_of(&address).as_str() {
                    "android" => android::shutdown_now(&device_id),
                    _ => sim::shutdown_device_now(&device_id),
                }
            }
            Ok::<(), String>(())
        })
        .await?;
    }

    state.shutdown_approved.store(true, Ordering::SeqCst);
    state.shutdown_prompt_pending.store(false, Ordering::SeqCst);
    app.exit(0);
    Ok(())
}

#[tauri::command]
fn answer_ask(state: State<'_, DesktopState>, qid: String, value: Value) -> bool {
    state.ingress.answer(&qid, value)
}

#[derive(serde::Deserialize)]
struct Attention {
    title: String,
    body: String,
    urgent: bool,
}

#[tauri::command]
fn set_attention(app: AppHandle, count: u32, alert: Option<Attention>) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.set_badge_count((count > 0).then_some(i64::from(count)));
    let Some(alert) = alert else {
        return;
    };
    if window.is_focused().unwrap_or(false) {
        return;
    }
    if alert.urgent {
        let _ = window.request_user_attention(Some(tauri::UserAttentionType::Informational));
    }
    let _ = app.notification().builder().title(alert.title).body(alert.body).show();
}

#[tauri::command]
async fn file_changes(state: State<'_, DesktopState>, project: String, path: String) -> Result<Vec<ChangeStep>, String> {
    let ingress = state.ingress.clone();
    off_main(move || Ok(ingress.file_changes(&project, &path))).await
}

#[tauri::command]
async fn file_relationships(
    project: String,
    path: String,
) -> Result<Vec<code_nav::FileRelation>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        let file = confine(&root, &path)?;
        code_nav::relationships(&root, &file)
    })
    .await
}

#[tauri::command]
async fn warm_code_nav(project: String) -> Result<(), String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        code_nav::warm(&root)
    })
    .await
}

#[tauri::command]
async fn project_files(project: String) -> Result<Vec<String>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        Ok(code_nav::list_files(&root))
    })
    .await
}

#[tauri::command]
async fn symbol_locations(
    project: String,
    path: String,
    symbol: String,
) -> Result<Vec<code_nav::SymbolLocation>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        let file = confine(&root, &path)?;
        code_nav::symbol_locations(&root, &file, &symbol)
    })
    .await
}

#[tauri::command]
async fn project_symbols(project: String) -> Result<Vec<code_nav::ProjectSymbol>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        code_nav::project_symbols(&root)
    })
    .await
}

#[tauri::command]
async fn git_file_states(project: String) -> Result<HashMap<String, String>, String> {
    off_main(move || Ok(projects::git_file_states(&find_project(&project)?.path))).await
}

#[tauri::command]
async fn git_head_file(project: String, path: String) -> Result<Option<String>, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        confine(&root, &path)?; // the path must belong to the selected project, blob or not
        Ok(projects::git_head_file(&root, &path))
    })
    .await
}

#[tauri::command]
async fn search_project(
    project: String,
    query: String,
    case_sensitive: bool,
    whole_word: bool,
) -> Result<code_nav::SearchResult, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        code_nav::search(&root, &query, case_sensitive, whole_word)
    })
    .await
}

#[tauri::command]
async fn read_file(project: String, path: String) -> Result<String, String> {
    off_main(move || {
        let file = confine(&find_project(&project)?.path, &path)?;
        if file.metadata().map(|meta| meta.len()).unwrap_or(0) > 2_000_000 {
            return Err("file is too large to open".into());
        }
        std::fs::read_to_string(&file).map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn write_file(project: String, path: String, contents: String) -> Result<(), String> {
    off_main(move || {
        let file = confine(&find_project(&project)?.path, &path)?;
        std::fs::write(&file, contents).map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
async fn ensure_document(
    project: String,
    path: String,
    contents: String,
) -> Result<String, String> {
    off_main(move || {
        let root = find_project(&project)?
            .path
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let relative = PathBuf::from(path.trim());
        if relative.is_absolute()
            || relative.components().any(|part| {
                matches!(
                    part,
                    std::path::Component::ParentDir
                        | std::path::Component::RootDir
                        | std::path::Component::Prefix(_)
                )
            })
        {
            return Err("document path must stay inside the selected project".into());
        }
        let file = root.join(&relative);
        let parent = file.parent().ok_or("document has no parent folder")?;
        let mut ancestor = parent;
        while !ancestor.exists() {
            ancestor = ancestor.parent().ok_or("document has no existing parent")?;
        }
        let ancestor = ancestor.canonicalize().map_err(|error| error.to_string())?;
        if !ancestor.starts_with(&root) {
            return Err("document path escaped the selected project".into());
        }
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        let parent = parent.canonicalize().map_err(|error| error.to_string())?;
        if !parent.starts_with(&root) {
            return Err("document path escaped the selected project".into());
        }
        if !file.exists() {
            let allowed = ["md", "markdown", "txt", "json", "yaml", "yml", "csv"];
            let extension = relative
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if !allowed.contains(&extension.as_str()) {
                return Err(
                    "new handoff documents must be text, Markdown, JSON, YAML, or CSV".into(),
                );
            }
            std::fs::write(&file, contents).map_err(|error| error.to_string())?;
        }
        Ok(relative.to_string_lossy().into_owned())
    })
    .await
}

#[derive(serde::Serialize)]
struct DirEntry {
    name: String,
    is_dir: bool,
}

#[tauri::command]
async fn read_dir(project: String, path: String) -> Result<Vec<DirEntry>, String> {
    off_main(move || {
        let relative = if path.trim().is_empty() {
            "."
        } else {
            path.as_str()
        };
        let dir = confine(&find_project(&project)?.path, relative)?;
        const DENYLIST: [&str; 8] = [
            "node_modules",
            "target",
            "build",
            "dist",
            "Pods",
            "DerivedData",
            "__pycache__",
            "venv",
        ];
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(&dir).map_err(|error| error.to_string())? {
            let Ok(entry) = entry else { continue };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') || DENYLIST.contains(&name.as_str()) {
                continue;
            }
            let is_dir = entry
                .file_type()
                .map(|kind| kind.is_dir())
                .unwrap_or_else(|_| entry.path().is_dir());
            entries.push(DirEntry { name, is_dir });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(entries)
    })
    .await
}

fn confine_new(root: &Path, path: &str) -> Result<PathBuf, String> {
    let relative = PathBuf::from(path.trim());
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err("path must stay inside the selected project".into());
    }
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    let target = root.join(&relative);
    let mut ancestor = target.parent().ok_or("path has no parent folder")?;
    while !ancestor.exists() {
        ancestor = ancestor.parent().ok_or("path has no existing parent")?;
    }
    let ancestor = ancestor.canonicalize().map_err(|error| error.to_string())?;
    if !ancestor.starts_with(&root) {
        return Err("path escaped the selected project".into());
    }
    Ok(target)
}

#[tauri::command]
async fn create_entry(project: String, path: String, is_dir: bool) -> Result<String, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        let target = confine_new(&root, &path)?;
        if target.exists() {
            return Err(format!("{} already exists", path.trim()));
        }
        if is_dir {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&target, "").map_err(|error| error.to_string())?;
        }
        Ok(path.trim().trim_start_matches("./").to_string())
    })
    .await
}

#[tauri::command]
async fn rename_entry(project: String, from: String, to: String) -> Result<String, String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        let source = confine(&root, &from)?;
        let target = confine_new(&root, &to)?;
        if target.exists() {
            return Err(format!("{} already exists", to.trim()));
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::rename(&source, &target).map_err(|error| error.to_string())?;
        Ok(to.trim().trim_start_matches("./").to_string())
    })
    .await
}

#[tauri::command]
async fn delete_entry(project: String, path: String) -> Result<(), String> {
    off_main(move || {
        let root = find_project(&project)?.path;
        let target = confine(&root, &path)?;
        let root = root.canonicalize().map_err(|error| error.to_string())?;
        if target == root {
            return Err("refusing to delete the project itself".into());
        }
        if target.is_dir() {
            std::fs::remove_dir_all(&target).map_err(|error| error.to_string())
        } else {
            std::fs::remove_file(&target).map_err(|error| error.to_string())
        }
    })
    .await
}

#[tauri::command]
async fn reveal_entry(project: String, path: String) -> Result<(), String> {
    off_main(move || reveal(&confine(&find_project(&project)?.path, &path)?)).await
}

fn full_path(path: &str) -> Result<PathBuf, String> {
    let raw = path.trim();
    let target = match raw.strip_prefix("~/") {
        Some(rest) => PathBuf::from(std::env::var_os("HOME").ok_or("no home folder")?).join(rest),
        None => PathBuf::from(raw),
    };
    if !target.is_absolute() {
        return Err(format!("not a full path: {raw}"));
    }
    if !target.exists() {
        return Err(format!("{} is not there.", target.display()));
    }
    Ok(target)
}

fn runs_code(target: &Path) -> bool {
    const RUNNABLE: &[&str] = &[
        "app", "command", "sh", "bash", "zsh", "fish", "tool", "pkg", "mpkg", "scpt", "applescript",
        "workflow", "terminal", "jar", "py", "rb", "pl", "js", "vbs", "exe", "bat", "cmd", "ps1",
        "msi", "url", "webloc", "inetloc", "fileloc", "prefpane", "action", "bundle", "plugin",
    ];
    let runnable = target
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| RUNNABLE.contains(&ext.to_ascii_lowercase().as_str()));
    #[cfg(unix)]
    let executable = {
        use std::os::unix::fs::PermissionsExt;
        target.is_file()
            && std::fs::metadata(target).is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
    };
    #[cfg(not(unix))]
    let executable = false;
    runnable || executable
}

#[tauri::command]
async fn locate_path(path: String) -> Result<Value, String> {
    off_main(move || {
        let target = full_path(&path)?;
        Ok(serde_json::json!({ "path": target.to_string_lossy(), "folder": target.is_dir() }))
    })
    .await
}

#[tauri::command]
async fn open_path(path: String, reveal_only: bool) -> Result<(), String> {
    off_main(move || {
        let target = full_path(&path)?;
        let real = std::fs::canonicalize(&target).map_err(|error| error.to_string())?;
        if reveal_only || runs_code(&target) || runs_code(&real) {
            reveal(&target)
        } else if target.is_dir() {
            open_folder(&target)
        } else {
            crate::platform::open(&target)
                .spawn()
                .map(|_| ())
                .map_err(|error| format!("could not open {}: {error}", target.display()))
        }
    })
    .await
}

fn reveal(target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        crate::platform::command("open")
            .arg("-R")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not reveal {}: {error}", target.display()))
    }
    #[cfg(target_os = "windows")]
    {
        let mut select = std::ffi::OsString::from("/select,");
        select.push(target);
        crate::platform::command("explorer")
            .arg(select)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("could not reveal {}: {error}", target.display()))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        open_folder(target.parent().unwrap_or(target))
    }
}

fn confine(root: &Path, path: &str) -> Result<PathBuf, String> {
    let candidate = PathBuf::from(path.trim());
    let candidate = if candidate.is_absolute() {
        candidate
    } else {
        root.join(candidate)
    };
    let resolved = candidate
        .canonicalize()
        .map_err(|error| format!("{}: {error}", candidate.display()))?;
    let root = root.canonicalize().map_err(|error| error.to_string())?;
    if !resolved.starts_with(&root) {
        return Err(format!("outside the project: {}", resolved.display()));
    }
    Ok(resolved)
}

#[tauri::command]
async fn list_modules(state: State<'_, DesktopState>) -> Result<Vec<modules::Module>, String> {
    let home = state.panel_home.clone();
    off_main(move || Ok(modules::describe(&home))).await
}

#[tauri::command]
async fn module_catalog(
    state: State<'_, DesktopState>,
) -> Result<Vec<modules::CatalogEntry>, String> {
    let home = state.panel_home.clone();
    off_main(move || Ok(modules::catalog(&home))).await
}

#[tauri::command]
async fn install_module(
    state: State<'_, DesktopState>,
    name: String,
) -> Result<Vec<modules::CatalogEntry>, String> {
    let home = state.panel_home.clone();
    off_main(move || modules::install(&home, &name)).await
}

#[tauri::command]
async fn uninstall_module(
    state: State<'_, DesktopState>,
    name: String,
) -> Result<Vec<modules::CatalogEntry>, String> {
    let home = state.panel_home.clone();
    off_main(move || modules::uninstall(&home, &name)).await
}

#[tauri::command]
async fn module_request(
    state: State<'_, DesktopState>,
    path: String,
    method: Option<String>,
    body: Option<String>,
) -> Result<Value, String> {
    let home = state.panel_home.clone();
    off_main(move || {
        let response = modules::serve(
            &home,
            &path,
            method.as_deref().unwrap_or("GET"),
            body.unwrap_or_default().into_bytes(),
        );
        let text = String::from_utf8_lossy(&response.body).into_owned();
        if response.status >= 400 {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    })
    .await
}

fn event_sink(app: &AppHandle) -> EventSink {
    let app = app.clone();
    Arc::new(move |mut event: ProjectEvent| {
        if let PanelEvent::VisualRequested {
            view,
            session_id,
            payload,
            ..
        } = &mut event.event
        {
            if view == "message" {
                if let Some(note) = reports::file(&event.project, session_id, payload) {
                    if let Some(object) = payload.as_object_mut() {
                        object.insert(
                            "_panel_note".into(),
                            Value::String(note.to_string_lossy().into_owned()),
                        );
                    }
                }
            }
        }
        let _ = app.emit(AGENT_EVENT, event);
    })
}

fn uuid_v4() -> String {
    uuid::Uuid::new_v4().to_string()
}

#[cfg(not(windows))]
fn ensure_login_path() {
    const OPEN: &str = "__PANEL_PATH__";
    const CLOSE: &str = "__END_PANEL_PATH__";
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string());
    let Ok(output) = crate::platform::command(&shell)
        .args(["-lc", &format!("printf '{OPEN}%s{CLOSE}' \"$PATH\"")])
        .output()
    else {
        return;
    };
    if !output.status.success() {
        return;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let login_path = match (stdout.find(OPEN), stdout.find(CLOSE)) {
        (Some(start), Some(end)) if end > start => stdout[start + OPEN.len()..end].trim(),
        _ => return,
    };
    if login_path.is_empty() {
        return;
    }

    let current = std::env::var("PATH").unwrap_or_default();
    let have: Vec<&str> = current.split(':').filter(|e| !e.is_empty()).collect();
    let gained: Vec<&str> = login_path
        .split(':')
        .filter(|entry| !entry.is_empty() && !have.contains(entry))
        .collect();
    if gained.is_empty() {
        return;
    }
    let merged: Vec<&str> = gained.iter().copied().chain(have.iter().copied()).collect();
    eprintln!(
        "[panel] PATH augmented from login shell (+{} dirs) — agents will resolve",
        gained.len()
    );
    std::env::set_var("PATH", merged.join(":"));
}

fn selftest() -> i32 {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    eprintln!(
        "[selftest] PATH={}",
        std::env::var("PATH").unwrap_or_default()
    );
    let dir = std::env::temp_dir();
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let shell_case: (&str, &[&str]) = if cfg!(windows) {
        ("powershell.exe", &["-NoProfile", "-Command", "echo PANEL_SHELL_OK"])
    } else {
        (&shell, &["-lc", "echo PANEL_SHELL_OK child_session=${CLAUDE_CODE_CHILD_SESSION:-none}"])
    };

    let cases: [(&str, &str, &[&str]); 8] = [
        ("shell", shell_case.0, shell_case.1),
        ("claude", "claude", &["--version"]),
        ("codex", "codex", &["--version"]),
        ("grok", "grok", &["--version"]),
        ("deepseek harness", "dshline", &["--version"]),
        ("opencode", "opencode", &["--version"]),
        (
            "opencode kimi k3",
            "opencode",
            &["--model", "kimi/kimi-k3", "--version"],
        ),
        (
            "opencode deepseek v4 flash",
            "opencode",
            &["--model", OPENCODE_DEEPSEEK, "--version"],
        ),
    ];

    let mut failures = 0;
    for (label, program, args) in cases {
        let (tx, rx) = mpsc::channel();
        let sink: TerminalSink = Arc::new(move |chunk: TerminalChunk| {
            let _ = tx.send(chunk);
        });
        let mut manager = TerminalManager::default();
        let spec = SpawnSpec::shell(&dir, 80, 24)
            .run(program, args.iter().map(|a| a.to_string()).collect());

        match manager.spawn(spec, sink) {
            Ok(id) => {
                let deadline = Instant::now() + Duration::from_secs(4);
                let mut out = String::new();
                while Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(chunk) => {
                            out.push_str(&chunk.data);
                            if chunk.closed {
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if !out.is_empty() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                let _ = manager.close(&id);
                let head: String = out.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
                eprintln!("[selftest] {label:>9}: STARTED — output: {head:?}");
            }
            Err(error) => {
                eprintln!("[selftest] {label:>9}: FAILED  — {error:#}");
                if label != "shell" {
                    failures += 1;
                }
            }
        }
    }
    if failures == 0 {
        eprintln!("[selftest] RESULT: all terminals start ✓");
        0
    } else {
        eprintln!("[selftest] RESULT: {failures} agent terminal(s) failed to start ✗");
        1
    }
}

// KEEP: an agent that restarts Panel hands it CLAUDE_CODE_CHILD_SESSION, and every Claude in its terminals stops saving transcripts.
fn drop_parent_claude_session() {
    let marks: Vec<_> = std::env::vars_os()
        .filter_map(|(key, _)| {
            let name = key.to_str()?;
            let mark = matches!(name, "CLAUDECODE" | "CLAUDE_PID" | "CLAUDE_PROJECT_DIR" | "CLAUDE_EFFORT" | "CLAUDE_ENV_FILE")
                || (name.starts_with("CLAUDE_CODE_") && name != "CLAUDE_CODE_FORCE_SESSION_PERSISTENCE");
            mark.then_some(key)
        })
        .collect();
    for key in marks {
        std::env::remove_var(key);
    }
}

fn main() {
    drop_parent_claude_session();
    #[cfg(not(windows))]
    if std::env::var_os("PANEL_NO_PATHFIX").is_none() {
        ensure_login_path();
    }
    #[cfg(windows)]
    if std::env::var_os("HOME").is_none() {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            std::env::set_var("HOME", profile);
        }
    }

    if std::env::var_os("PANEL_SELFTEST").is_some() {
        std::process::exit(selftest());
    }

    let builder = tauri::Builder::default();
    #[cfg(any(windows, target_os = "linux"))]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        if let Some(window) = app.get_webview_window("main") {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
    }));
    builder
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .register_asynchronous_uri_scheme_protocol("project-icon", |_ctx, request, responder| {
            tauri::async_runtime::spawn_blocking(move || {
                responder.respond(project_icon_response(&request));
            });
        })
        .register_asynchronous_uri_scheme_protocol("project-asset", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<DesktopState>();
                responder.respond(project_asset_response(&state.panel_home, &request));
            });
        })
        .register_asynchronous_uri_scheme_protocol("module", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn_blocking(move || {
                let state = app.state::<DesktopState>();
                responder.respond(module_response(&state.panel_home, &request));
            });
        })
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                if let Some(title) = &app.config().product_name {
                    window.set_title(title)?;
                }
            }
            if let Ok(resource_dir) = app.path().resource_dir() {
                let bundled = resource_dir.join("host");
                if bundled.is_dir() {
                    paths::init_resources(bundled);
                }
            }
            let upgraded = paths::migrate();
            let panel_home = paths::resources_root();
            modules::seed_installed(&panel_home, upgraded);
            let ingress = Ingress::serve(event_sink(&app.handle().clone()))?;
            let links = app.handle().clone();
            ingress.on_link(Arc::new(move |url| queue_links(&links, [url])));
            let clears = app.handle().clone();
            ingress.on_clear(Arc::new(move |instance, pid, follow| clear_terminal(&clears, &instance, pid, follow)));
            let sessions = app.handle().clone();
            ingress.on_session(Arc::new(move |op, body| session_request(&sessions, op, body)));
            for project in all_projects().into_iter().filter(|project| project.exists) {
                ingress.register_project(&project.id, &project.path);
            }
            let _ = std::fs::write(channel_file("ingress-port"), ingress.port().to_string());
            app.manage(DesktopState {
                terminals: Mutex::new(TerminalManager::default()),
                debugger: Arc::new(debug::DebugManager::default()),
                ingress,
                sessions: Mutex::new(HashMap::new()),
                sleeping: Mutex::new(HashMap::new()),
                sims: Arc::new(Mutex::new(HashMap::new())),
                panel_home,
                shutdown_prompt_pending: AtomicBool::new(false),
                shutdown_approved: AtomicBool::new(false),
                wall_live: AtomicBool::new(false),
                made: made::MadeWatch::default(),
            });
            let saver = app.handle().clone();
            std::thread::spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(120));
                let state = saver.state::<DesktopState>();
                if state.wall_live.load(Ordering::SeqCst) {
                    save_wall(&saver, &state);
                }
            });
            watch_portfolio(app.handle().clone());
            pocket::start(app.handle().clone());
            if matches!(service(), "portfolio" | "combined") {
                watch_sprints(app.handle().clone());
                watch_ops(app.handle().clone());
            }
            if require_monitor().is_ok() {
                watch_fleet(app.handle().clone());
            }
            #[cfg(any(windows, target_os = "linux"))]
            let _ = app.deep_link().register_all();
            let links = app.handle().clone();
            app.deep_link().on_open_url(move |event| {
                queue_links(&links, event.urls().into_iter().map(String::from));
            });
            if let Ok(Some(urls)) = app.deep_link().get_current() {
                queue_links(app.handle(), urls.into_iter().map(String::from));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            resume_ticket,
            close_finished,
            workspace::open_studio,
            workspace::workspace_sessions,
            workspace::cached_proceeds,
            workspace::archive_exports,
            open_fleet_unit,
            live_world,
            live_stop,
            launch_context,
            manager_project,
            main_folder_project,
            cpo_preprompt,
            set_cpo_preprompt,
            reset_cpo_preprompt,
            project_desk::project_desk,
            project_desk::project_desk_overview,
            project_desk::project_desk_save,
            sprint_board,
            sprint_set_goal,
            sprint_add_goal,
            sprint_log,
            sprint_create,
            sprint_read,
            sprint_write,
            inbox::inbox_messages,
            inbox::inbox_keep,
            notebook::read_notebook,
            notebook::save_notebook,
            list_projects,
            list_groups,
            set_project_group,
            add_group,
            project_modules,
            add_project,
            pick_project_folder,
            open_project_folder,
            open_revenuecat_setup,
            project_dashboard,
            project_standings,
            ops_map,
            project_activity,
            git_overview,
            debug_profiles,
            debug_targets,
            debug_status,
            debug_breakpoints,
            debug_set_breakpoints,
            debug_start,
            debug_request,
            debug_stop,
            project_working_set,
            list_sessions,
            skills_catalog,
            skills_read,
            skills_read_document,
            skills_session_policy,
            skills_session_set,
            skills_session_restart,
            skills_save,
            skills_resources,
            skills_resource_read,
            skills_resource_save,
            skills_archive,
            skills_usage,
            restore_wall,
            live_wall,
            start_session,
            session_history,
            search_history,
            resume_history,
            take_links,
            stop_session,
            session_memory,
            sleep_session,
            wake_session,
            session_cwd,
            session_busy,
            write_terminal,
            save_pasted_file,
            resize_terminal,
            close_terminal,
            start_sim,
            list_simulators,
            run_inventory,
            close_idle_sims,
            sim_targets,
            device_leases,
            android_targets,
            ios_targets,
            sim_focus,
            open_server,
            open_link,
            clipboard_text,
            open_media,
            made_entries,
            cancel_shutdown,
            shutdown_panel,
            answer_ask,
            set_attention,
            file_changes,
            file_relationships,
            symbol_locations,
            project_symbols,
            search_project,
            git_file_states,
            git_head_file,
            read_file,
            write_file,
            ensure_document,
            read_dir,
            create_entry,
            rename_entry,
            delete_entry,
            reveal_entry,
            locate_path,
            open_path,
            project_files,
            warm_code_nav,
            list_modules,
            module_catalog,
            flags::flags_read,
            flags::flags_set,
            lid::lid_awake_read,
            lid::lid_awake_set,
            install_module,
            uninstall_module,
            module_request,
        ])
        .build(tauri::generate_context!())
        .expect("Panel desktop failed")
        .run(|app, event| match event {
            tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } => {
                if guard_shutdown(app) {
                    api.prevent_close();
                }
            }
            tauri::RunEvent::ExitRequested { api, .. } => {
                if guard_shutdown(app) {
                    api.prevent_exit();
                } else {
                    let port = channel_file("ingress-port");
                    let ours = app.state::<DesktopState>().ingress.port().to_string();
                    if std::fs::read_to_string(&port).ok().as_ref() == Some(&ours) {
                        let _ = std::fs::remove_file(port);
                    }
                }
            }
            _ => {}
        });
}

#[cfg(test)]
mod origin_tests {
    use super::app_origin;

    #[test]
    fn only_the_app_page_may_fetch_project_files() {
        assert!(app_origin("tauri://localhost"));
        assert!(app_origin("http://localhost:1421"));
        assert!(!app_origin("module://panel"));
        assert!(!app_origin("http://module.localhost"));
        assert!(app_origin("http://tauri.localhost"));
        assert!(!app_origin("https://example.com"));
        assert!(!app_origin("http://localhost.evil.com"));
    }
}

#[cfg(test)]
mod link_tests {
    use super::web_link;

    #[test]
    fn only_plain_web_links_may_be_opened() {
        assert!(web_link("https://github.com/appgea/panel/pull/12"));
        assert!(web_link("http://localhost:3000/"));
        for bad in [
            "file:///etc/passwd",
            "vscode://open?x",
            "javascript:alert(1)",
            "-a Terminal",
            "https://",
            "https://example.com/a b",
            "https://example.com/\nopen -a Calculator",
        ] {
            assert!(!web_link(bad), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_path_that_would_run_is_only_revealed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("panel-runs-code-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Evil.app")).unwrap();
        let tool = dir.join("tool");
        std::fs::write(&tool, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(dir.join("shot.png"), "").unwrap();
        assert!(super::runs_code(&dir.join("Evil.app")));
        assert!(super::runs_code(&dir.join("go.COMMAND")));
        assert!(super::runs_code(&tool));
        assert!(!super::runs_code(&dir.join("shot.png")));
        assert!(!super::runs_code(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod finished_tests {
    use super::{finished_grace, history::Ending, replaced};

    #[test]
    fn only_finished_agents_close_and_the_surest_ones_first() {
        let minutes = |ending, exited| finished_grace(ending, exited).map(|grace| grace.as_secs() / 60);
        let over = |reported, left_running| Ending::Over { reported, left_running };
        for exited in [false, true] {
            assert_eq!(minutes(Ending::Open, exited), None);
            assert_eq!(minutes(over(true, true), exited), None);
            assert_eq!(minutes(Ending::Asked { left_running: true }, exited), None);
            assert_eq!(minutes(Ending::Asked { left_running: false }, exited), Some(180));
        }
        assert_eq!(minutes(over(false, false), true), Some(1));
        assert_eq!(minutes(over(true, false), false), Some(10));
        assert_eq!(minutes(over(false, false), false), Some(30));
        assert_eq!(minutes(Ending::Unknown, true), Some(30));
        assert_eq!(minutes(Ending::Unknown, false), None);
    }

    #[test]
    fn only_the_newest_top_chat_is_kept_for_good() {
        assert!(!replaced(Some(5), &[]));
        assert!(!replaced(Some(5), &[3, 4]));
        assert!(replaced(Some(5), &[3, 9]));
        assert!(!replaced(None, &[]));
        assert!(replaced(None, &[3]));
    }
}

#[cfg(test)]
mod wall_tests {
    use super::SavedWall;

    #[test]
    fn a_wall_saved_before_sleep_still_restores_awake() {
        let old = r#"{"saved_at":1,"sessions":[{"id":"a","project":"p","kind":"claude",
            "title":"claude","cwd":"/tmp","screen":"$ "}]}"#;
        let wall: SavedWall = serde_json::from_str(old).unwrap();
        assert!(!wall.sessions[0].asleep);
        assert!(wall.sessions[0].conversation.is_none());
    }
}
