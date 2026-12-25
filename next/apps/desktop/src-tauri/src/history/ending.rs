//! Whether a conversation is over, read from the end of the agent's own record.
//!
//! A finished turn is not a finished conversation: the agent may have asked something, or be
//! waiting for a job it left running. Panel closes tabs on this answer, so every doubt is `Open`.

use super::{claude, codex, valid_session_id};
use serde_json::Value;
use std::collections::HashSet;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Enough for the last few turns, however much their tools printed.
const TAIL_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ending {
    /// Mid turn or cut off.
    Open,
    /// The turn ended and a question to the human still stands.
    Asked {
        left_running: bool,
    },
    Over {
        /// Its last report to the human said the work is done.
        reported: bool,
        /// The record shows a background job or a timer whose end it does not show.
        left_running: bool,
    },
    /// No record, or an agent whose record does not say.
    Unknown,
}

pub fn ending(engine: &str, conversation: &str) -> Ending {
    if !valid_session_id(conversation) {
        return Ending::Unknown;
    }
    let (path, read): (_, fn(&str) -> Ending) = match engine {
        "claude" => (claude::transcript(conversation), of_claude),
        "codex" => (codex::rollout(conversation), of_codex),
        _ => return Ending::Unknown,
    };
    path.and_then(|path| tail(&path)).map_or(Ending::Unknown, |text| read(&text))
}

/// The end of the file, from the first whole line.
fn tail(path: &Path) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let from = if start == 0 { 0 } else { text.find('\n')? + 1 };
    Some(text[from..].to_string())
}

fn records(text: &str) -> impl Iterator<Item = (&str, Value)> {
    text.lines().filter_map(|line| Some((line, serde_json::from_str(line).ok()?)))
}

/// Whether the agent's closing words leave something for the human to answer.
fn asks(text: &str) -> bool {
    const WAITING: [&str; 8] = [
        "waiting for you", "waiting on you", "waiting for your", "waiting on your", "need your ", "needs your ",
        "your decision", "your call",
    ];
    let prose: Vec<&str> = text.split("```").step_by(2).flat_map(|part| part.split('`').step_by(2)).collect();
    let prose = prose.join(" ").to_lowercase();
    prose.split_whitespace().any(|word| word.contains(['?', '？']) && !word.contains("://"))
        || WAITING.iter().any(|phrase| prose.contains(phrase))
}

/// What the agent told the human through Panel's report tool.
fn hear_report(outcome: &str, waits: &mut bool, reported: &mut bool) {
    *reported = outcome == "done";
    *waits = !*reported;
}

fn of_claude(text: &str) -> Ending {
    const TIMER: &str = "timer";
    let mut over = None;
    // A question stands until the human writes or a report says done. A job that ends, or another
    // session's message, wakes the agent for a turn that need not repeat it.
    let (mut waits, mut reported) = (false, false);
    let mut running: HashSet<String> = HashSet::new();
    for (line, record) in records(text) {
        for note in line.split("<task-id>").skip(1) {
            running.remove(note.split('<').next().unwrap_or_default());
        }
        if record["isSidechain"] == true {
            continue;
        }
        let content = &record["message"]["content"];
        let blocks = content.as_array().map(Vec::as_slice).unwrap_or_default();
        match record["type"].as_str().unwrap_or_default() {
            "user" => {
                let result = &record["toolUseResult"];
                if let Some(job) = result["backgroundTaskId"].as_str() {
                    running.insert(job.to_string());
                }
                if let Some(agent) = result["agentId"].as_str().filter(|_| result["isAsync"] == true) {
                    running.insert(agent.to_string());
                }
                let words = content.as_str().or_else(|| blocks.iter().find_map(|block| block["text"].as_str()));
                let words = words.unwrap_or_default().trim();
                if words.starts_with("<command-name>/exit<") || words.starts_with("<command-name>/quit<") {
                    (over, waits) = (Some(true), false);
                    running.clear();
                    continue;
                }
                if words.starts_with("<command-") || words.starts_with("<local-command") {
                    continue;
                }
                over = Some(false);
                let prompted = !words.is_empty()
                    && !words.starts_with("<task-notification>")
                    && !words.starts_with("Stop hook feedback")
                    && record["isCompactSummary"] != true;
                if prompted {
                    reported = false;
                    // The agent was given something new, so it no longer sits waiting for old jobs.
                    running.retain(|job| job == TIMER);
                    let origin = record["origin"]["kind"].as_str().unwrap_or("human");
                    if origin == "human" && record["isMeta"] != true && !words.starts_with("Another Claude session") {
                        waits = false;
                    }
                }
            }
            "assistant" => {
                let ended = record["message"]["stop_reason"] == "end_turn" && record["isApiErrorMessage"] != true;
                over = Some(ended);
                for block in blocks {
                    let input = &block["input"];
                    match block["name"].as_str().unwrap_or_default() {
                        name if name.ends_with("send_to_user") => {
                            hear_report(input["outcome"].as_str().unwrap_or_default(), &mut waits, &mut reported);
                        }
                        "CronCreate" => drop(running.insert(TIMER.into())),
                        "ScheduleWakeup" if input["stop"] != true => drop(running.insert(TIMER.into())),
                        "CronDelete" | "ScheduleWakeup" => drop(running.remove(TIMER)),
                        "TaskStop" => drop(running.remove(input["task_id"].as_str().unwrap_or_default())),
                        _ if ended => waits |= asks(block["text"].as_str().unwrap_or_default()),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    verdict(over, waits, reported, !running.is_empty())
}

fn of_codex(text: &str) -> Ending {
    let mut over = None;
    let (mut waits, mut reported) = (false, false);
    for (line, record) in records(text) {
        let payload = &record["payload"];
        match payload["type"].as_str().unwrap_or_default() {
            "task_started" => (over, waits, reported) = (Some(false), false, false),
            "turn_aborted" => over = Some(false),
            "task_complete" => {
                over = Some(true);
                waits |= asks(payload["last_agent_message"].as_str().unwrap_or_default());
            }
            // Codex calls tools from a script, so the report is text inside it.
            "custom_tool_call" | "function_call" if line.contains("send_to_user") => {
                let said = line.rsplit("outcome").next().unwrap_or_default();
                let word = said.split(|c: char| !c.is_ascii_alphabetic() && c != '_').find(|word| !word.is_empty());
                hear_report(word.unwrap_or_default(), &mut waits, &mut reported);
            }
            _ => {}
        }
    }
    verdict(over, waits, reported, false)
}

fn verdict(over: Option<bool>, waits: bool, reported: bool, left_running: bool) -> Ending {
    match over {
        None => Ending::Unknown,
        Some(true) if waits => Ending::Asked { left_running },
        Some(true) => Ending::Over { reported, left_running },
        Some(false) => Ending::Open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;

    const OVER: Ending = Ending::Over { reported: false, left_running: false };
    const ASKED: Ending = Ending::Asked { left_running: false };

    fn read(of: fn(&str) -> Ending, records: &[Value]) -> Ending {
        of(&records.iter().map(|record| format!("{record}\n")).collect::<String>())
    }

    fn human(text: &str) -> Value {
        json!({"type":"user","origin":{"kind":"human"},"message":{"content":text}})
    }

    fn peer(text: &str) -> Value {
        json!({"type":"user","isMeta":true,"origin":{"kind":"peer"},"message":{"content":text}})
    }

    fn notified(job: &str) -> Value {
        json!({"type":"user","origin":{"kind":"task-notification"},
            "message":{"content":format!("<task-notification>\n<task-id>{job}</task-id>")}})
    }

    fn says(text: &str) -> Value {
        json!({"type":"assistant","message":{"stop_reason":"end_turn","content":[{"type":"text","text":text}]}})
    }

    fn calls(name: &str, input: Value) -> Value {
        json!({"type":"assistant","message":{"stop_reason":"tool_use","content":[{"type":"tool_use","name":name,"input":input}]}})
    }

    fn left(job: &str) -> Value {
        json!({"type":"user","toolUseResult":{"backgroundTaskId":job},
            "message":{"content":[{"type":"tool_result","tool_use_id":"t"}]}})
    }

    #[test]
    fn a_turn_that_ended_plainly_is_over_and_one_that_was_cut_off_is_not() {
        let done = [human("do it"), says("Done. See https://a.b/c?d=1 and `why?`.")];
        assert_eq!(read(of_claude, &done), OVER);
        let book = json!({"type":"system","subtype":"turn_duration"});
        assert_eq!(read(of_claude, &[done[0].clone(), done[1].clone(), book]), OVER);
        for cut_off in [
            human("one more"),
            calls("Bash", json!({})),
            human("[Request interrupted by user]"),
            json!({"type":"assistant","isApiErrorMessage":true,"message":{"stop_reason":"end_turn","content":[]}}),
        ] {
            assert_eq!(read(of_claude, &[done[0].clone(), done[1].clone(), cut_off.clone()]), Ending::Open, "{cut_off}");
        }
        assert_eq!(read(of_claude, &[]), Ending::Unknown);
    }

    #[test]
    fn a_question_stands_until_the_human_writes_or_the_work_is_reported_done() {
        let asked = [human("do it"), says("Ship it to the store?")];
        let after = |more: &[Value]| read(of_claude, &[&asked[..], more].concat());
        assert_eq!(after(&[]), ASKED);
        assert_eq!(after(&[notified("a"), says("That job ended.")]), ASKED);
        assert_eq!(after(&[peer("status"), says("All fine.")]), ASKED);
        assert_eq!(after(&[human("yes"), says("Shipped.")]), OVER);
        let report = |outcome: &str| calls("mcp__appgea-panel__send_to_user", json!({"outcome":outcome}));
        let reported = Ending::Over { reported: true, left_running: false };
        assert_eq!(after(&[peer("yes"), report("done"), says("Shipped.")]), reported);
        assert_eq!(after(&[human("yes"), report("needs_decision"), says("Filed.")]), ASKED);
        assert_eq!(after(&[json!({"type":"user","message":{"content":"<command-name>/exit</command-name>"}})]), OVER);
    }

    #[test]
    fn a_job_or_timer_with_no_end_in_the_record_is_left_running() {
        let running = Ending::Over { reported: false, left_running: true };
        let started = [human("build"), left("b1"), says("The build runs.")];
        let after = |more: &[Value]| read(of_claude, &[&started[..], more].concat());
        assert_eq!(after(&[]), running);
        assert_eq!(after(&[notified("b2"), says("Another one ended.")]), running);
        assert_eq!(after(&[notified("b1"), says("Built.")]), OVER);
        assert_eq!(after(&[calls("TaskStop", json!({"task_id":"b1"})), says("Stopped.")]), OVER);
        let timed = [human("watch"), calls("CronCreate", json!({})), says("Watching."), peer("hi"), says("Hi.")];
        assert_eq!(read(of_claude, &timed), running);
    }

    #[test]
    fn codex_is_over_when_its_last_turn_completed_without_a_question() {
        let event = |kind: &str, said: &str| json!({"type":"event_msg","payload":{"type":kind,"last_agent_message":said}});
        let report = |outcome: &str| json!({"type":"response_item","payload":{"type":"custom_tool_call",
            "input":format!("tools.send_to_user({{title:\"T\",outcome:\"{outcome}\",flow:[]}})")}});
        let (start, done) = (event("task_started", ""), event("task_complete", "Pushed."));
        assert_eq!(read(of_codex, &[start.clone(), done.clone()]), OVER);
        assert_eq!(read(of_codex, &[start.clone(), done.clone(), start.clone()]), Ending::Open);
        assert_eq!(read(of_codex, &[start.clone(), event("turn_aborted", "")]), Ending::Open);
        assert_eq!(read(of_codex, &[start.clone(), event("task_complete", "Which one?")]), ASKED);
        assert_eq!(read(of_codex, &[start.clone(), report("blocked"), done.clone()]), ASKED);
        assert_eq!(read(of_codex, &[start, report("done"), done]), Ending::Over { reported: true, left_running: false });
    }

    /// `PANEL_ENDINGS=claude:<id>,codex:<id> cargo test endings_on_this_machine -- --ignored --nocapture`
    #[test]
    #[ignore = "reads this machine's own conversations"]
    fn endings_on_this_machine() {
        for pair in std::env::var("PANEL_ENDINGS").unwrap().split(',') {
            let (engine, id) = pair.split_once(':').unwrap();
            println!("{pair}: {:?}", ending(engine, id));
        }
    }
}
