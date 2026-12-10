
use super::opencode::{file_of, step, Read};
use super::track::{path_hints, Track};
use serde_json::Value;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read as _, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

const TAIL_BYTES: u64 = 64 << 10;
const START_SLACK_MS: u64 = 5_000;

pub struct Want {
    pub agent: String,
    pub pid: u32,
    pub started_ms: Option<u64>,
}

#[derive(Clone)]
struct Head {
    session: String,
    pid: u32,
    model: Option<String>,
}

#[derive(Default)]
struct Cache {
    heads: HashMap<PathBuf, Head>,
    tracks: HashMap<PathBuf, (SystemTime, u64, Track)>,
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

fn dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from)?;
    Some(home.join(".appgeapanel/state/kosu")).filter(|p| p.is_dir())
}

pub fn read(wants: &[Want]) -> HashMap<String, Read> {
    let mut out = HashMap::new();
    if wants.is_empty() {
        return out;
    }
    let Some(dir) = dir() else { return out };
    let Ok(entries) = fs::read_dir(&dir) else { return out };
    let files: Vec<(PathBuf, SystemTime, u64)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((e.path(), meta.modified().ok()?, meta.len()))
        })
        .collect();
    let mut cache = cache().lock().unwrap_or_else(|p| p.into_inner());
    cache.heads.retain(|p, _| files.iter().any(|f| f.0 == *p));
    cache.tracks.retain(|p, _| files.iter().any(|f| f.0 == *p));
    for w in wants {
        let earliest = w.started_ms.map(|s| s.saturating_sub(START_SLACK_MS));
        let mut found: Option<(&PathBuf, SystemTime, u64, Head)> = None;
        for (path, mtime, len) in &files {
            if earliest.is_some_and(|e| ms(*mtime) < e) {
                continue;
            }
            if !cache.heads.contains_key(path) {
                if let Some(head) = head_of(path) {
                    cache.heads.insert(path.clone(), head);
                }
            }
            let Some(head) = cache.heads.get(path).filter(|h| h.pid == w.pid) else { continue };
            if found.as_ref().is_none_or(|f| *mtime > f.1) {
                found = Some((path, *mtime, *len, head.clone()));
            }
        }
        let Some((path, mtime, len, head)) = found else { continue };
        let fresh = matches!(cache.tracks.get(path), Some((m, l, _)) if *m == mtime && *l == len);
        if !fresh {
            let track = fold(&tail(path, len));
            cache.tracks.insert(path.clone(), (mtime, len, track));
        }
        let mut track = cache.tracks[path].2.clone();
        track.model = track.model.or(head.model);
        out.insert(w.agent.clone(), Read { session: head.session, title: None, track, subs: Vec::new() });
    }
    out
}

fn ms(t: SystemTime) -> u64 {
    t.duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn head_of(path: &Path) -> Option<Head> {
    let mut line = String::new();
    BufReader::new(File::open(path).ok()?).read_line(&mut line).ok()?;
    head_in(&line)
}

fn head_in(line: &str) -> Option<Head> {
    let row: Value = serde_json::from_str(line).ok()?;
    if row["type"] != "meta" {
        return None;
    }
    Some(Head { session: row["session"].as_str()?.to_string(), pid: u32::try_from(row["pid"].as_u64()?).ok()?, model: row["model"].as_str().map(str::to_string) })
}

fn tail(path: &Path, len: u64) -> String {
    let Ok(mut f) = File::open(path) else { return String::new() };
    let start = len.saturating_sub(TAIL_BYTES);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut bytes = Vec::new();
    if f.take(TAIL_BYTES).read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if start == 0 {
        return text;
    }
    text.split_once('\n').map(|(_, rest)| rest.to_string()).unwrap_or_default()
}

fn fold(text: &str) -> Track {
    let mut t = Track::default();
    let mut stalled: Option<String> = None;
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else { continue };
        let at = row["t"].as_u64().unwrap_or(0);
        t.last_ms = t.last_ms.max(at);
        if !row["helper"].is_null() {
            continue;
        }
        match row["type"].as_str().unwrap_or_default() {
            "meta" => {
                if let Some(m) = row["model"].as_str() {
                    t.model = Some(m.to_string());
                }
            }
            "assistant" => {
                stalled = None;
                if let Some(first) = row["text"].as_str().and_then(|x| x.lines().map(str::trim).find(|l| !l.is_empty())) {
                    t.last_text = Some(first.chars().take(160).collect());
                }
                for call in row["tool_calls"].as_array().into_iter().flatten() {
                    let input: Value = call["arguments"].as_str().and_then(|a| serde_json::from_str(a).ok()).unwrap_or(Value::Null);
                    let command = input["command"].as_str();
                    for p in command.map(path_hints).unwrap_or_default().into_iter().chain(file_of(&input)) {
                        t.saw_path(p);
                    }
                    let Some(step) = step(call["name"].as_str().unwrap_or_default(), &input, command, at) else { continue };
                    if let Some(f) = step.file.as_ref().filter(|_| step.station == super::track::Station::Build) {
                        if !t.files.contains(f) {
                            t.files.push(f.clone());
                        }
                    }
                    t.steps += 1;
                    t.open.push((call["id"].as_str().unwrap_or_default().to_string(), step));
                }
            }
            "tool" => {
                stalled = None;
                let id = row["id"].as_str().unwrap_or_default();
                if let Some(i) = t.open.iter().position(|(open, _)| open == id) {
                    let (_, mut step) = t.open.remove(i);
                    step.ok = Some(row["status"] == "ok");
                    if t.done.len() >= 40 {
                        t.done.pop_front();
                    }
                    t.done.push_back(step);
                }
            }
            "error" => {
                let kind = row["kind"].as_str().unwrap_or("provider");
                stalled = Some(format!("The model returned a {kind} error."));
            }
            "end" => t.open.clear(),
            _ => {}
        }
    }
    if stalled.is_some() {
        t.last_text = stalled;
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: &str = r#"{"t":1000,"type":"meta","session":"kosu_abc123def456","model":"deepseek-v4.1-flash","effort":"high","cwd":"/x","version":"0.1.0","pid":58527}"#;

    fn call(t: u64, id: &str, name: &str, args: &str) -> String {
        let arguments = serde_json::to_string(args).unwrap();
        format!(r#"{{"t":{t},"type":"assistant","text":"Looking.","reasoning_chars":0,"tool_calls":[{{"id":"{id}","name":"{name}","arguments":{arguments}}}],"ms":900}}"#)
    }

    fn result(t: u64, id: &str, name: &str, status: &str) -> String {
        format!(r#"{{"t":{t},"type":"tool","name":"{name}","id":"{id}","input":{{}},"status":"{status}","exit":0,"output":"secret output","ms":5}}"#)
    }

    #[test]
    fn the_first_row_names_the_session_and_its_process() {
        let head = head_in(META).unwrap();
        assert_eq!((head.session.as_str(), head.pid), ("kosu_abc123def456", 58527));
        assert_eq!(head.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert!(head_in(r#"{"t":1,"type":"user","text":"hi"}"#).is_none());
        assert!(head_in("").is_none());
    }

    #[test]
    fn a_call_without_its_result_is_the_step_running_now() {
        let text = [META.to_string(), call(2000, "c1", "read", r#"{"path":"/x/a.rs"}"#), result(2100, "c1", "read", "ok"), call(3000, "c2", "shell", r#"{"command":"git status"}"#)].join("\n");
        let t = fold(&text);
        assert_eq!(t.model.as_deref(), Some("deepseek-v4.1-flash"));
        assert_eq!(t.steps, 2);
        assert_eq!(t.done.len(), 1);
        assert_eq!(t.done[0].label, "Read a.rs");
        assert_eq!(t.done[0].ok, Some(true));
        let now = t.now().unwrap();
        assert_eq!(now.label, "Ran git status");
        assert_eq!(now.at_ms, 3000);
        assert_eq!(t.last_ms, 3000);
        assert_eq!(t.last_text.as_deref(), Some("Looking."));
    }

    #[test]
    fn a_failed_result_closes_its_step_as_failed_and_an_end_closes_the_rest() {
        let text = [META.to_string(), call(2000, "c1", "shell", r#"{"command":"cargo test"}"#), result(2100, "c1", "shell", "error"), call(3000, "c2", "edit", r#"{"path":"/x/b.rs"}"#), r#"{"t":4000,"type":"end","reason":"signal 15"}"#.to_string()].join("\n");
        let t = fold(&text);
        assert_eq!(t.done[0].ok, Some(false));
        assert!(t.now().is_none());
        assert_eq!(t.files, vec!["/x/b.rs".to_string()]);
    }

    #[test]
    fn a_helper_row_keeps_the_agent_fresh_but_adds_no_step() {
        let text = [META.to_string(), call(2000, "c1", "task", r#"{"tasks":[{"prompt":"check a"}]}"#), r#"{"t":9000,"type":"assistant","text":"","tool_calls":[{"id":"h0","name":"shell","arguments":"{}"}],"ms":1,"helper":1}"#.to_string()].join("\n");
        let t = fold(&text);
        assert_eq!(t.steps, 1);
        assert_eq!(t.helpers(), 1);
        assert_eq!(t.last_ms, 9000);
    }

    #[test]
    fn a_provider_error_is_said_until_the_next_row() {
        let err = r#"{"t":3000,"type":"error","kind":"server","message":"Server(\"HTTP 503: overloaded\")"}"#;
        let t = fold(&[META.to_string(), call(2000, "c1", "read", r#"{"path":"/x/a.rs"}"#), result(2100, "c1", "read", "ok"), err.to_string()].join("\n"));
        assert_eq!(t.last_text.as_deref(), Some("The model returned a server error."));
        let t = fold(&[META.to_string(), err.to_string(), call(4000, "c2", "read", r#"{"path":"/x/a.rs"}"#)].join("\n"));
        assert_eq!(t.last_text.as_deref(), Some("Looking."));
    }

    #[test]
    fn the_tail_starts_at_a_whole_row_and_the_pid_picks_the_newest_file() {
        let dir = std::env::temp_dir().join(format!("kosu-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let big = format!("{META}\n{}\n{}\n", "x".repeat(TAIL_BYTES as usize), call(2000, "c1", "read", r#"{"path":"/x/a.rs"}"#));
        let file = dir.join("kosu_abc123def456.jsonl");
        fs::write(&file, &big).unwrap();
        let len = fs::metadata(&file).unwrap().len();
        let t = fold(&tail(&file, len));
        assert_eq!(t.now().unwrap().label, "Read a.rs");
        assert_eq!(head_of(&file).unwrap().pid, 58527);
        fs::remove_dir_all(&dir).unwrap();
    }
}
