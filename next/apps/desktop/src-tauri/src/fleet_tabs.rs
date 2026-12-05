use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const PREFIX: &str = "fleet:";
pub(crate) const KIND: &str = "fleet";

pub(crate) static OPENING: Mutex<()> = Mutex::new(());
static DISMISSED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

pub(crate) fn dismiss(name: &str) {
    DISMISSED.lock().unwrap().insert(name.to_string());
}

pub(crate) fn welcome(name: &str) {
    DISMISSED.lock().unwrap().remove(name);
}

pub(crate) fn dismissed(name: &str) -> bool {
    DISMISSED.lock().unwrap().contains(name)
}

pub(crate) fn forget_gone(live: &[String]) {
    DISMISSED.lock().unwrap().retain(|name| live.contains(name));
}

pub(crate) fn units_json() -> PathBuf {
    std::env::var_os("FLEET_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".appgeapanel/state/fleet"))
        .join("units.json")
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Running {
    pub name: String,
    pub title: String,
    pub app: String,
}

pub(crate) fn socket() -> String {
    std::env::var("PANEL_FLEET_SOCKET")
        .ok()
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'))
        .unwrap_or_else(|| "fleet".into())
}

pub(crate) fn is_name(name: &str) -> bool {
    let Some((kind, id)) = name.rsplit_once('-') else {
        return false;
    };
    id.len() == 6
        && id.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
        && !kind.is_empty()
        && kind
            .split('-')
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

pub(crate) fn session_id(name: &str) -> String {
    format!("{PREFIX}{name}")
}

pub(crate) fn name_of(session_id: &str) -> Option<&str> {
    session_id.strip_prefix(PREFIX).filter(|name| is_name(name))
}

pub(crate) fn program(target: &str, live: &[String], socket: &str) -> Result<(String, Vec<String>), String> {
    if !is_name(target) {
        return Err(format!("not a fleet unit name: {target}"));
    }
    if !live.iter().any(|name| name == target) {
        return Err(format!("no fleet unit runs as {target}"));
    }
    Ok((
        "tmux".into(),
        vec!["-L".into(), socket.into(), "attach".into(), "-t".into(), format!("={target}")],
    ))
}

#[cfg(unix)]
unsafe extern "C" {
    fn getuid() -> u32;
}

fn tmux_socket_exists(socket: &str) -> bool {
    #[cfg(unix)]
    {
        let dir = std::env::var_os("TMUX_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        let uid = unsafe { getuid() };
        return dir.join(format!("tmux-{uid}")).join(socket).exists();
    }
    #[cfg(not(unix))]
    {
        let _ = socket;
        true
    }
}

pub(crate) fn live_sessions(socket: &str) -> Vec<String> {
    if !tmux_socket_exists(socket) {
        return Vec::new();
    }
    let Ok(out) = crate::platform::command("tmux")
        .args(["-L", socket, "list-sessions", "-F", "#{session_name}"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|name| is_name(name))
        .map(String::from)
        .collect()
}

pub(crate) fn running(units_json: &Path, live: &[String]) -> Vec<Running> {
    let units: Value = std::fs::read_to_string(units_json)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null);
    live.iter().map(|name| describe(name, &units)).collect()
}

fn describe(name: &str, units: &Value) -> Running {
    let unit = units
        .as_object()
        .and_then(|all| all.values().find(|u| u["session"].as_str() == Some(name)));
    let (kind, id) = name.rsplit_once('-').unwrap_or((name, ""));
    let held = unit
        .and_then(|u| u["held"].as_array())
        .and_then(|held| held.first())
        .and_then(Value::as_u64);
    let title = match held {
        Some(issue) => format!("{kind} {id} #{issue}"),
        None => format!("{kind} {id}"),
    };
    let app = unit
        .and_then(|u| {
            u["app"]
                .as_str()
                .filter(|a| !a.is_empty())
                .or_else(|| u["apps"].as_array().and_then(|a| a.first()).and_then(Value::as_str))
        })
        .unwrap_or("")
        .to_string();
    Running { name: name.into(), title, app }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fleet_program_attaches_only_to_a_live_unit() {
        let live = vec!["opus-5bc67c".to_string(), "terra-0a1b2c".to_string()];
        let (bin, args) = program("opus-5bc67c", &live, "fleet").unwrap();
        assert_eq!(bin, "tmux");
        assert_eq!(args, ["-L", "fleet", "attach", "-t", "=opus-5bc67c"]);
        assert!(program("sonnet-123456", &live, "fleet").is_err());
        assert!(program("supervisor", &["supervisor".into()], "fleet").is_err());
        assert!(program("opus-5bc67c; rm -rf ~", &live, "fleet").is_err());
        assert!(program("opus-5BC67C", &["opus-5BC67C".into()], "fleet").is_err());
    }

    #[test]
    fn fleet_target_names_follow_kind_and_id() {
        assert!(is_name("opus-5bc67c"));
        assert!(is_name("opencode-go-0a1b2c"));
        assert!(!is_name("supervisor"));
        assert!(!is_name("-5bc67c"));
        assert!(!is_name("opus-5bc67"));
        assert!(!is_name("opus--5bc67c"));
        assert!(!is_name("op us-5bc67c"));
        assert_eq!(name_of("fleet:opus-5bc67c"), Some("opus-5bc67c"));
        assert_eq!(name_of("opus-5bc67c"), None);
    }

    #[test]
    fn fleet_unit_reads_its_issue_and_app() {
        let units = serde_json::json!({
            "5bc67c": {"session": "opus-5bc67c", "held": [5169], "app": "", "apps": ["panel"]},
            "0a1b2c": {"session": "terra-0a1b2c", "held": [], "app": "tavla"}
        });
        assert_eq!(
            describe("opus-5bc67c", &units),
            Running { name: "opus-5bc67c".into(), title: "opus 5bc67c #5169".into(), app: "panel".into() }
        );
        assert_eq!(describe("terra-0a1b2c", &units).app, "tavla");
        assert_eq!(describe("haiku-ffffff", &units).title, "haiku ffffff");
    }
}
