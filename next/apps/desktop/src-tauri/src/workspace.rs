use super::{all_projects, channel_file, find_project, paths};
use serde_json::{json, Value};
use std::fs;

#[tauri::command]
pub async fn open_studio(
    project: Option<String>,
    file: Option<String>,
    line: Option<u32>,
    column: Option<u32>,
) -> Result<(), String> {
    super::off_main(move || {
        let mut url = tauri::Url::parse("kuralstudio://workspace").unwrap();
        if let Some(id) = project {
            let root = find_project(&id)?
                .path
                .canonicalize()
                .map_err(|e| e.to_string())?;
            url.query_pairs_mut()
                .append_pair("root", &root.to_string_lossy());
            if let Some(path) = file {
                let target = root.join(path).canonicalize().map_err(|e| e.to_string())?;
                if !target.starts_with(&root) || !target.is_file() {
                    return Err("The diagnostic points outside this project.".into());
                }
                url.query_pairs_mut()
                    .append_pair("file", &target.to_string_lossy())
                    .append_pair("line", &line.unwrap_or(1).to_string())
                    .append_pair("column", &column.unwrap_or(1).to_string());
            }
        }
        let status = std::process::Command::new("/usr/bin/open")
            .args(["-b", "com.appgea.kural-studio", url.as_str()])
            .status()
            .map_err(|e| e.to_string())?;
        if status.success() {
            Ok(())
        } else {
            Err("Kural Studio could not open.".into())
        }
    })
    .await
}

// No prompts, transcripts, environment variables or keystrokes leave the terminal.
#[tauri::command]
pub fn workspace_sessions(rows: Vec<[String; 4]>) -> Result<(), String> {
    let path = channel_file("workspace.json");
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let data = json!({"pid":std::process::id(), "rows":rows});
    fs::write(&temp, data.to_string())
        .and_then(|_| fs::rename(temp, path))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn archive_exports(undo: bool) -> Result<Value, String> {
    if super::service() != "portfolio"
        || !cfg!(target_os = "macos")
        || std::env::var_os("PANEL_USER_HOME").is_some()
    {
        return Ok(json!({"changed":0,"remaining":0}));
    }
    super::off_main(move || {
        let out = super::platform::command(super::platform::python())
            .args([
                "-I",
                "-c",
                include_str!("../../../../launcher/archive-exports.py"),
            ])
            .arg(paths::user_root().join("state"))
            .arg(if undo { "undo" } else { "archive" })
            .output()
            .map_err(|error| error.to_string())?;
        if !out.status.success() {
            return Err("Could not organize Desktop exports. Check Desktop access.".into());
        }
        serde_json::from_slice(&out.stdout).map_err(|error| error.to_string())
    })
    .await
}

#[tauri::command]
pub async fn cached_proceeds() -> Result<Vec<Value>, String> {
    super::off_main(|| {
        let dir = paths::user_root().join("state/revenuecat/cache");
        let read = |file| fs::read(file).ok().and_then(|raw| serde_json::from_slice::<Value>(&raw).ok());
        let mut rows = vec![];
        let mut known = std::collections::HashSet::new();
        for project in all_projects() {
            let Some(cfg) = read(project.path.join(".panel/revenuecat.json")) else {continue};
            let Some(id) = cfg["project_id"].as_str() else {continue};
            let currency = cfg["currency"].as_str().unwrap_or("USD").to_uppercase();
            let kind = cfg["revenue_type"].as_str().unwrap_or("proceeds");
            if kind != "proceeds" || !known.insert(id.to_owned()) {continue}
            use sha2::{Sha256, Digest};
            let hash = format!("{:x}",Sha256::digest(format!("{id}:{currency}:{kind}")));
            let Some(data) = read(dir.join(format!("{}.json",&hash[..24]))) else {continue};
            if data["projectId"] != id || data["revenueType"] != "proceeds" || data["currency"] != currency {continue}
            let (Some(now),Some(prev),Some(at)) = (data["revenue28d"].as_f64(), data["previousRevenue28d"].as_f64(),data["fetchedAt"].as_i64()) else {continue};
            rows.push(json!({"project":project.id,"name":project.name,"currency":currency,"now":now,"prev":prev,"at":at}));
        }
        Ok(rows)
    }).await
}
