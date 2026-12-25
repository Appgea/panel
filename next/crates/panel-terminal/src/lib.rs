use anyhow::{anyhow, Context, Result};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard};
use std::thread;
use uuid::Uuid;

mod draft;
#[cfg(windows)]
mod processes;
#[cfg(windows)]
pub use processes::{programs, Program};

pub type TerminalSink = Arc<dyn Fn(TerminalChunk) + Send + Sync + 'static>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalChunk {
    pub terminal_id: String,
    pub data: String,
    pub closed: bool,
}

const SCREEN_CAP: usize = 192 * 1024;
const CURSOR_QUERY: &str = "\x1b[6n";

struct TerminalSession {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    screen: Arc<Screen>,
    draft: draft::Draft,
    #[cfg(windows)]
    job: Option<job::Job>,
}

fn trim_screen(screen: &mut String) {
    if screen.len() > SCREEN_CAP * 2 {
        trim_to_cap(screen);
    }
}

fn screen_start(screen: &str) -> usize {
    if screen.len() <= SCREEN_CAP {
        return 0;
    }
    let cut = screen.ceil_char_boundary(screen.len() - SCREEN_CAP);
    screen[cut..].find('\n').map_or(cut, |at| cut + at + 1)
}

fn trim_to_cap(screen: &mut String) {
    screen.drain(..screen_start(screen));
}

#[derive(Default)]
struct Kept {
    text: String,
    total: u64,
    at_ms: u64,
    ended: bool,
}

/// What a terminal printed, between the thread that reads it and the thread that shows it.
/// The reader only ever writes here, so a window that is slow, hidden or stuck never holds a program up:
/// a full output pipe stops the program in the middle of a write.
#[derive(Default)]
struct Screen {
    kept: Mutex<Kept>,
    changed: Condvar,
}

impl Screen {
    fn lock(&self) -> LockResult<MutexGuard<'_, Kept>> {
        self.kept.lock()
    }

    fn push(&self, data: &str) {
        if let Ok(mut kept) = self.lock() {
            kept.push(data, now_ms());
        }
        self.changed.notify_all();
    }

    fn end(&self) {
        if let Ok(mut kept) = self.lock() {
            kept.ended = true;
        }
        self.changed.notify_all();
    }

    /// Waits for output after `from`. Gives it, the new place, and whether the terminal ended.
    /// A viewer too far behind gets a cleared screen and what is still kept.
    fn next(&self, from: u64) -> Option<(String, u64, bool)> {
        let mut kept = self.lock().ok()?;
        while kept.total == from && !kept.ended {
            kept = self.changed.wait(kept).ok()?;
        }
        let (reset, text) = kept.since(from);
        let data = if reset { format!("\x1bc{text}") } else { text.to_owned() };
        Some((data, kept.total, kept.ended))
    }
}

impl Kept {
    fn push(&mut self, data: &str, now_ms: u64) {
        self.text.push_str(data);
        self.total += data.len() as u64;
        self.at_ms = now_ms;
        trim_screen(&mut self.text);
    }

    fn since(&self, from: u64) -> (bool, &str) {
        let first = self.total - self.text.len() as u64;
        if from >= first && from <= self.total {
            let at = (from - first) as usize;
            if self.text.is_char_boundary(at) {
                return (false, &self.text[at..]);
            }
        }
        (true, &self.text[screen_start(&self.text)..])
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ScreenTail {
    pub total: u64,
    pub reset: bool,
    pub data: String,
    pub cols: u16,
    pub rows: u16,
    pub quiet_ms: u64,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub struct SpawnSpec {
    pub cwd: PathBuf,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub cols: u16,
    pub rows: u16,
    pub answer_cursor_query: bool,
}

impl SpawnSpec {
    pub fn shell(cwd: impl Into<PathBuf>, cols: u16, rows: u16) -> Self {
        Self {
            cwd: cwd.into(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            cols,
            rows,
            answer_cursor_query: false,
        }
    }

    pub fn answering_cursor_query(mut self) -> Self {
        self.answer_cursor_query = true;
        self
    }

    pub fn run(mut self, command: impl Into<String>, args: Vec<String>) -> Self {
        self.command = Some(command.into());
        self.args = args;
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }
}

#[derive(Default)]
pub struct TerminalManager {
    sessions: HashMap<String, TerminalSession>,
}

impl TerminalManager {
    pub fn open(
        &mut self,
        cwd: impl AsRef<Path>,
        cols: u16,
        rows: u16,
        sink: TerminalSink,
    ) -> Result<String> {
        self.spawn(SpawnSpec::shell(cwd.as_ref(), cols, rows), sink)
    }

    pub fn spawn(&mut self, spec: SpawnSpec, sink: TerminalSink) -> Result<String> {
        let SpawnSpec {
            cwd,
            command: program,
            args,
            env,
            cols,
            rows,
            answer_cursor_query,
        } = spec;
        if !cwd.is_dir() {
            return Err(anyhow!("terminal folder does not exist: {}", cwd.display()));
        }

        let pair = native_pty_system().openpty(PtySize {
            rows: rows.max(2),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        })?;

        #[cfg(windows)]
        let plain_shell = program.is_none() && args.is_empty();
        let program = program.unwrap_or_else(default_shell);
        #[cfg(windows)]
        let terminal_path = windows_terminal_path();
        #[cfg(windows)]
        let (launch, mut prefix) = windows_launch(&program, &terminal_path);
        #[cfg(windows)]
        if plain_shell {
            prefix.extend(["-NoExit".into(), "-EncodedCommand".into(), powershell_encoded(POWERSHELL_FOLLOW_CWD)]);
        }
        #[cfg(not(windows))]
        let (launch, prefix) = (program.clone(), Vec::<String>::new());
        let mut command = CommandBuilder::new(&launch);
        for arg in prefix.into_iter().chain(args) {
            command.arg(arg);
        }
        command.cwd(&cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("FORCE_HYPERLINK", "1");
        #[cfg(windows)]
        command.env("PATH", &terminal_path);
        for (key, value) in env {
            command.env(key, value);
        }
        let child = pair
            .slave
            .spawn_command(command)
            .with_context(|| format!("start {program}"))?;
        drop(pair.slave);
        #[cfg(windows)]
        let job = child.process_id().and_then(job::Job::holding);

        let terminal_id = Uuid::new_v4().to_string();
        let reader_id = terminal_id.clone();
        let mut reader = pair.master.try_clone_reader()?;
        let writer = Arc::new(Mutex::new(pair.master.take_writer()?));
        // Weak: a console host still waiting for input only leaves once its input closes, so a
        // reader that owned the writer kept the host, and itself, alive after the terminal closed.
        let reader_writer = Arc::downgrade(&writer);
        let screen = Arc::new(Screen::default());
        let reader_screen = Arc::clone(&screen);
        #[cfg(windows)]
        if let Some(pid) = child.process_id() {
            processes::tell_when_ended(pid, Arc::clone(&screen));
        }
        let shown = Arc::clone(&screen);
        thread::spawn(move || {
            const BATCH_WINDOW: std::time::Duration = std::time::Duration::from_millis(12);
            let mut from = 0;
            while let Some((data, total, ended)) = shown.next(from) {
                from = total;
                if !data.is_empty() {
                    sink(TerminalChunk { terminal_id: reader_id.clone(), data, closed: false });
                }
                if ended {
                    sink(TerminalChunk { terminal_id: reader_id, data: String::new(), closed: true });
                    return;
                }
                thread::sleep(BATCH_WINDOW);
            }
        });
        thread::spawn(move || {
            let mut buffer = [0_u8; 8192];
            let mut carry: Vec<u8> = Vec::new();
            // The Windows console host asks for the cursor before it starts the program and waits for the answer. Panel
            // answers it here: left to the window, a tab nobody was looking at never started.
            let mut host_asks = cfg!(windows);
            loop {
                let read = match reader.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                let mut data = decode_stream(&mut carry, &buffer[..read]);
                if data.is_empty() {
                    continue;
                }
                let from_host = std::mem::take(&mut host_asks) && data.starts_with(CURSOR_QUERY);
                if from_host || answer_cursor_query && data.contains(CURSOR_QUERY) {
                    if let Some(Ok(mut out)) = reader_writer.upgrade().as_ref().map(|writer| writer.lock()) {
                        let _ = out.write_all(b"\x1b[1;1R");
                        let _ = out.flush();
                    };
                }
                if from_host {
                    // Answered once: the window must not answer it again as typed keys.
                    data.drain(..CURSOR_QUERY.len());
                }
                if !data.is_empty() {
                    reader_screen.push(&data);
                }
            }
            reader_screen.end();
        });

        self.sessions.insert(
            terminal_id.clone(),
            TerminalSession {
                master: pair.master,
                writer,
                child,
                screen,
                draft: draft::Draft::default(),
                #[cfg(windows)]
                job,
            },
        );
        Ok(terminal_id)
    }

    pub fn screen(&self, terminal_id: &str) -> Option<String> {
        self.sessions
            .get(terminal_id)
            .and_then(|session| session.screen.lock().ok())
            .map(|kept| kept.text[screen_start(&kept.text)..].to_owned())
    }

    pub fn tail(&self, terminal_id: &str, from: u64) -> Option<ScreenTail> {
        let session = self.sessions.get(terminal_id)?;
        let size = session.master.get_size().ok()?;
        let kept = session.screen.lock().ok()?;
        let (reset, data) = kept.since(from);
        Some(ScreenTail {
            total: kept.total,
            reset,
            data: data.to_owned(),
            cols: size.cols,
            rows: size.rows,
            quiet_ms: now_ms().saturating_sub(kept.at_ms),
        })
    }

    pub fn size_and_quiet(&self, terminal_id: &str) -> Option<(u16, u16, u64)> {
        let session = self.sessions.get(terminal_id)?;
        let size = session.master.get_size().ok()?;
        let quiet_ms = now_ms().saturating_sub(session.screen.lock().ok()?.at_ms);
        Some((size.cols, size.rows, quiet_ms))
    }

    pub fn write(&mut self, terminal_id: &str, data: &str) -> Result<()> {
        let session = self
            .sessions
            .get_mut(terminal_id)
            .ok_or_else(|| anyhow!("terminal is not open"))?;
        let mut writer = session.writer.lock().map_err(|_| anyhow!("terminal writer is poisoned"))?;
        writer.write_all(data.as_bytes())?;
        writer.flush()?;
        session.draft.typed(data);
        Ok(())
    }

    /// Whether somebody typed into this terminal and has not sent it.
    pub fn has_unsent_input(&self, terminal_id: &str) -> bool {
        self.sessions.get(terminal_id).is_some_and(|session| session.draft.is_unsent())
    }

    pub fn resize(&mut self, terminal_id: &str, cols: u16, rows: u16) -> Result<()> {
        let session = self
            .sessions
            .get_mut(terminal_id)
            .ok_or_else(|| anyhow!("terminal is not open"))?;
        session.master.resize(PtySize {
            rows: rows.max(2),
            cols: cols.max(2),
            pixel_width: 0,
            pixel_height: 0,
        })?;
        Ok(())
    }

    pub fn close(&mut self, terminal_id: &str) -> Result<()> {
        if let Some(closing) = self.take(terminal_id) {
            closing.end();
        }
        Ok(())
    }

    pub fn take(&mut self, terminal_id: &str) -> Option<ClosingTerminal> {
        self.sessions.remove(terminal_id).map(ClosingTerminal)
    }

    pub fn pid(&self, terminal_id: &str) -> Option<u32> {
        self.sessions
            .get(terminal_id)
            .and_then(|session| session.child.process_id())
    }

    pub fn foreground_pid(&self, terminal_id: &str) -> Option<u32> {
        #[cfg(unix)]
        {
            self.sessions
                .get(terminal_id)
                .and_then(|session| session.master.process_group_leader())
                .filter(|pid| *pid > 0)
                .map(|pid| pid as u32)
        }
        #[cfg(not(unix))]
        {
            let _ = terminal_id;
            None
        }
    }

    pub fn holding(&self, pid: u32) -> Option<String> {
        self.sessions
            .keys()
            .find(|id| self.foreground_pid(id) == Some(pid))
            .cloned()
    }

    pub fn is_running(&mut self, terminal_id: &str) -> bool {
        self.sessions
            .get_mut(terminal_id)
            .map(|session| !matches!(session.child.try_wait(), Ok(Some(_))))
            .unwrap_or(false)
    }
}

pub struct ClosingTerminal(TerminalSession);

impl ClosingTerminal {
    pub fn end(self) {
        let mut session = self.0;
        let tree = session.child.process_id().map(descendants).unwrap_or_default();
        #[cfg(windows)]
        {
            drop(session.job.take());
            if let Some(pid) = session.child.process_id() {
                kill_tree(pid);
            }
        }
        let _ = session.child.kill();
        let _ = session.child.wait();
        end_all(&tree);
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        let ids: Vec<_> = self.sessions.keys().cloned().collect();
        for id in ids {
            let _ = self.close(&id);
        }
    }
}

fn decode_stream(carry: &mut Vec<u8>, chunk: &[u8]) -> String {
    if carry.is_empty() {
        if let Ok(text) = std::str::from_utf8(chunk) {
            return text.to_owned();
        }
    }
    carry.extend_from_slice(chunk);
    let mut out = String::with_capacity(carry.len());
    loop {
        match std::str::from_utf8(carry) {
            Ok(text) => {
                out.push_str(text);
                carry.clear();
                break;
            }
            Err(err) => {
                let valid = err.valid_up_to();
                if valid > 0 {
                    out.push_str(std::str::from_utf8(&carry[..valid]).expect("prefix is valid"));
                }
                match err.error_len() {
                    Some(bad) => {
                        out.push('\u{FFFD}');
                        carry.drain(..valid + bad);
                    }
                    None => {
                        carry.drain(..valid);
                        break;
                    }
                }
            }
        }
    }
    out
}

#[derive(Default)]
struct ProcessTable {
    children: HashMap<u32, Vec<u32>>,
    resident: HashMap<u32, u64>,
    commands: HashMap<u32, String>,
}

const TOOL_SHELL: &str = "/.claude/shell-snapshots/";

/// Windows lists programs by file name only. An agent's own helpers there run as node, python, cmd
/// or its own exe, so a shell under it is a command it started.
#[cfg(windows)]
const TOOL_SHELLS: [&str; 4] = ["bash.exe", "sh.exe", "powershell.exe", "pwsh.exe"];

fn is_tool(command: &str) -> bool {
    #[cfg(windows)]
    if TOOL_SHELLS.iter().any(|shell| command.eq_ignore_ascii_case(shell)) {
        return true;
    }
    command.contains(TOOL_SHELL)
}

impl ProcessTable {
    fn read() -> Self {
        Self::try_read().unwrap_or_default()
    }

    fn try_read() -> Option<Self> {
        #[cfg(windows)]
        return processes::table();
        #[cfg(not(windows))]
        {
            let out = std::process::Command::new("ps")
                .args(["-A", "-o", "pid=,ppid=,rss=,command="])
                .output()
                .ok()
                .filter(|out| out.status.success())?;
            Some(Self::parse(&String::from_utf8_lossy(&out.stdout)))
        }
    }

    #[cfg(any(test, not(windows)))]
    fn parse(text: &str) -> Self {
        let mut table = Self::default();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let (Some(Ok(pid)), Some(Ok(ppid))) =
                (fields.next().map(str::parse::<u32>), fields.next().map(str::parse::<u32>))
            else {
                continue;
            };
            table.children.entry(ppid).or_default().push(pid);
            if let Some(Ok(kilobytes)) = fields.next().map(str::parse::<u64>) {
                table.resident.insert(pid, kilobytes * 1024);
            }
            let command = fields.collect::<Vec<_>>().join(" ");
            if !command.is_empty() {
                table.commands.insert(pid, command);
            }
        }
        table
    }

    fn runs_tool(&self, root: u32) -> bool {
        self.below(root)
            .iter()
            .any(|pid| self.commands.get(pid).is_some_and(|command| is_tool(command)))
    }

    fn below(&self, root: u32) -> Vec<u32> {
        let mut found = Vec::new();
        let mut queue = vec![root];
        while let Some(pid) = queue.pop() {
            for &child in self.children.get(&pid).map(Vec::as_slice).unwrap_or_default() {
                found.push(child);
                queue.push(child);
            }
        }
        found
    }

    fn tree_bytes(&self, root: u32) -> Option<u64> {
        let own = *self.resident.get(&root)?;
        Some(own + self.below(root).iter().filter_map(|pid| self.resident.get(pid)).sum::<u64>())
    }
}

fn descendants(root: u32) -> Vec<u32> {
    ProcessTable::read().below(root)
}

pub fn inspect_trees(roots: &[u32]) -> (HashMap<u32, u64>, Option<std::collections::HashSet<u32>>) {
    if roots.is_empty() {
        return (HashMap::new(), Some(std::collections::HashSet::new()));
    }
    let Some(table) = ProcessTable::try_read() else {
        return (HashMap::new(), None);
    };
    let bytes = roots
        .iter()
        .filter_map(|&root| Some((root, table.tree_bytes(root)?)))
        .collect();
    let busy = roots.iter().copied().filter(|&root| table.runs_tool(root)).collect();
    (bytes, Some(busy))
}

pub fn tree_memory(roots: &[u32]) -> HashMap<u32, u64> {
    let table = ProcessTable::read();
    roots
        .iter()
        .filter_map(|&root| Some((root, table.tree_bytes(root)?)))
        .collect()
}

pub fn running_tools(roots: &[u32]) -> Option<std::collections::HashSet<u32>> {
    let table = ProcessTable::try_read()?;
    Some(roots.iter().copied().filter(|&root| table.runs_tool(root)).collect())
}

pub fn tool_running(root: u32) -> bool {
    ProcessTable::try_read().is_none_or(|table| table.runs_tool(root))
}

#[cfg(unix)]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
fn end_all(pids: &[u32]) {
    if pids.is_empty() {
        return;
    }
    const SIGTERM: i32 = 15;
    const SIGKILL: i32 = 9;
    let mut alive: Vec<i32> = pids.iter().filter_map(|&p| i32::try_from(p).ok()).filter(|&p| p > 0).collect();
    for &pid in &alive {
        unsafe { kill(pid, SIGTERM) };
    }
    for _ in 0..20 {
        thread::sleep(std::time::Duration::from_millis(50));
        alive.retain(|&pid| unsafe { kill(pid, 0) } == 0);
        if alive.is_empty() {
            return;
        }
    }
    for &pid in &alive {
        unsafe { kill(pid, SIGKILL) };
    }
}

#[cfg(not(unix))]
fn end_all(pids: &[u32]) {
    let _ = pids;
}

#[cfg(windows)]
fn kill_tree(pid: u32) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

#[cfg(windows)]
fn windows_terminal_path() -> std::ffi::OsString {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let Some(appdata) = std::env::var_os("APPDATA") else { return current };
    let npm = PathBuf::from(appdata).join("npm");
    let mut paths: Vec<PathBuf> = std::env::split_paths(&current).collect();
    if npm.is_dir() && !paths.iter().any(|path| {
        path.to_string_lossy().eq_ignore_ascii_case(&npm.to_string_lossy())
    }) {
        paths.push(npm);
    }
    std::env::join_paths(paths).unwrap_or(current)
}

#[cfg(all(test, windows))]
mod windows_opencode_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires OpenCode installed with npm; run with --test-threads=1"]
    fn opencode_starts_in_shell_and_direct_terminals_with_a_stale_path() {
        let original_path = std::env::var_os("PATH");
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        std::env::set_var("PATH", std::env::join_paths([
            system.join("System32"),
            system.join("System32/WindowsPowerShell/v1.0"),
        ]).unwrap());
        for (program, args, marker) in [
            ("powershell.exe", vec!["-NoProfile", "-Command",
                "& opencode --version; if ($LASTEXITCODE -ne 0) { exit 1 }; Write-Output PANEL_OPENCODE_OK"],
                "PANEL_OPENCODE_OK"),
            ("opencode", vec!["--version"], ""),
        ] {
            let (tx, rx) = mpsc::channel();
            let sink: TerminalSink = Arc::new(move |chunk| { let _ = tx.send(chunk); });
            let mut terminals = TerminalManager::default();
            let spec = SpawnSpec::shell(std::env::temp_dir(), 100, 30)
                .run(program, args.into_iter().map(str::to_owned).collect())
                .answering_cursor_query();
            let id = terminals.spawn(spec, sink).unwrap();
            let deadline = Instant::now() + Duration::from_secs(20);
            let mut output = String::new();
            while Instant::now() < deadline {
                if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
                    output.push_str(&chunk.data);
                    let version = output.split(|c: char| !c.is_ascii_digit() && c != '.')
                        .any(|word| word.split('.').count() == 3
                            && word.split('.').all(|part| !part.is_empty()));
                    if chunk.closed || (version && output.contains(marker)) { break; }
                }
            }
            terminals.close(&id).unwrap();
            let version = output.split(|c: char| !c.is_ascii_digit() && c != '.')
                .any(|word| word.split('.').count() == 3
                    && word.split('.').all(|part| !part.is_empty()));
            assert!(version, "{program} did not print an OpenCode version: {output}");
            assert!(output.contains(marker), "{program} did not run OpenCode: {output}");
            assert!(!output.contains("CommandNotFoundException"), "{output}");
            eprintln!("{program}: {output}");
        }
        match original_path {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
    }
}

#[cfg(all(test, windows))]
mod windows_exit_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    fn consoles() -> usize {
        let me = std::process::id();
        let out = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &format!(
                "@(Get-CimInstance Win32_Process -Filter \"ParentProcessId={me} AND Name='conhost.exe'\" | Where-Object CommandLine -like '*--headless*').Count")])
            .output().unwrap();
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
    }

    fn host_count_settles_at(expected: usize) -> bool {
        (0..10).any(|_| {
            thread::sleep(Duration::from_millis(200));
            consoles() == expected
        })
    }

    fn start(args: &[&str], answer_cursor_query: bool) -> (TerminalManager, String, mpsc::Receiver<TerminalChunk>) {
        let (tx, rx) = mpsc::channel();
        let sink: TerminalSink = Arc::new(move |chunk| { let _ = tx.send(chunk); });
        let mut terminals = TerminalManager::default();
        let mut spec = SpawnSpec::shell(std::env::temp_dir(), 100, 30)
            .run("cmd.exe", args.iter().map(|arg| arg.to_string()).collect());
        spec.answer_cursor_query = answer_cursor_query;
        let id = terminals.spawn(spec, sink).unwrap();
        (terminals, id, rx)
    }

    /// What was printed until `stop` or ten seconds, and whether the terminal said it ended.
    fn listen(rx: &mpsc::Receiver<TerminalChunk>, stop: impl Fn(&str) -> bool) -> (String, bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut output = String::new();
        while Instant::now() < deadline && !stop(&output) {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(100)) {
                output.push_str(&chunk.data);
                if chunk.closed {
                    return (output, true);
                }
            }
        }
        (output, false)
    }

    // One test, because it counts the console hosts of this whole process.
    #[test]
    fn a_program_that_ends_ends_its_terminal_and_closing_leaves_nothing_behind() {
        let (mut ended, id, rx) = start(&["/C", "echo done"], true);
        let (output, closed) = listen(&rx, |_| false);
        assert!(output.contains("done"), "{output:?}");
        assert!(closed, "the program ended and its terminal never said so");
        ended.close(&id).unwrap();
        assert!(host_count_settles_at(0));

        // A program that still runs must never be called ended, and its later output must still arrive.
        let (mut alive, id, rx) = start(&["/K", "echo up"], true);
        let quiet_until = Instant::now() + Duration::from_secs(3);
        let (_, closed) = listen(&rx, |_| Instant::now() > quiet_until);
        assert!(!closed, "a running program was reported as ended");
        alive.write(&id, "echo la^ter\r").unwrap();
        let (output, closed) = listen(&rx, |output| output.contains("later"));
        assert!(output.contains("later") && !closed, "{output:?}");
        alive.close(&id).unwrap();
        assert!(host_count_settles_at(0));

        // Nobody answers the host's first cursor question here; closing must still end the host.
        let (mut mute, id, _rx) = start(&["/K", "echo up"], false);
        assert!(host_count_settles_at(1));
        mute.close(&id).unwrap();
        assert!(host_count_settles_at(0), "a console host outlived its terminal");

        for (command, is_tool) in [("powershell -NoProfile -Command Write-Output up; Start-Sleep 20", true), ("ping -n 20 127.0.0.1", false)] {
            let (mut terminals, id, rx) = start(&["/C", command], true);
            let (output, _) = listen(&rx, |output| output.contains("up") || output.contains("127.0.0.1"));
            let pid = terminals.pid(&id).unwrap();
            let (bytes, busy) = inspect_trees(&[pid]);
            assert_eq!(busy.unwrap().contains(&pid), is_tool, "{command}: {output:?}");
            assert!(bytes[&pid] > 1024 * 1024, "{bytes:?}");
            terminals.close(&id).unwrap();
        }
        assert!(host_count_settles_at(0));
    }
}

#[cfg(windows)]
fn windows_launch(program: &str, terminal_path: &std::ffi::OsStr) -> (String, Vec<String>) {
    use std::path::{Path, PathBuf};
    let unchanged = (program.to_string(), Vec::new());
    if Path::new(program).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("exe")) {
        return unchanged;
    }
    let candidates: Vec<PathBuf> = if program.contains(['\\', '/']) {
        vec![PathBuf::from(program)]
    } else {
        std::env::split_paths(terminal_path).map(|dir| dir.join(program)).collect()
    };
    for base in candidates {
        if base.with_extension("exe").is_file() || base.with_extension("com").is_file() {
            return unchanged;
        }
        let shim = base.with_extension("cmd");
        let Ok(text) = std::fs::read_to_string(&shim) else { continue };
        let dir = shim.parent().unwrap_or(Path::new("."));
        let target = text
            .split('"')
            .filter_map(|part| part.strip_prefix("%dp0%\\"))
            .filter(|part| !part.eq_ignore_ascii_case("node.exe"))
            .last()
            .map(|relative| dir.join(relative));
        let Some(target) = target else {
            return ("cmd.exe".into(), vec!["/C".into(), shim.to_string_lossy().into_owned()]);
        };
        let target_text = target.to_string_lossy().into_owned();
        let is_script = matches!(
            target.extension().and_then(|ext| ext.to_str()),
            Some("js" | "cjs" | "mjs")
        );
        if !is_script {
            return (target_text, Vec::new());
        }
        let local_node = dir.join("node.exe");
        let node = if local_node.is_file() {
            local_node.to_string_lossy().into_owned()
        } else {
            "node".into()
        };
        return (node, vec![target_text]);
    }
    unchanged
}

#[cfg(windows)]
mod job {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attributes: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    const EXTENDED_LIMIT_INFORMATION: i32 = 9;
    const KILL_ON_JOB_CLOSE: u64 = 0x2000;
    const PROCESS_SET_QUOTA: u32 = 0x0100;
    const PROCESS_TERMINATE: u32 = 0x0001;

    pub struct Job(isize);

    impl Job {
        pub fn holding(pid: u32) -> Option<Job> {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let job = Job(job as isize);
                let mut info = [0u64; 18];
                info[2] = KILL_ON_JOB_CLOSE;
                let size = std::mem::size_of_val(&info) as u32;
                if SetInformationJobObject(job.0 as _, EXTENDED_LIMIT_INFORMATION, info.as_ptr().cast(), size) == 0 {
                    return None;
                }
                let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if process.is_null() {
                    return None;
                }
                let assigned = AssignProcessToJobObject(job.0 as _, process) != 0;
                CloseHandle(process);
                assigned.then_some(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0 as _);
            }
        }
    }
}

#[cfg(windows)]
const POWERSHELL_FOLLOW_CWD: &str = "$global:__panelPrompt = $function:prompt\n\
function global:prompt { $shown = & $global:__panelPrompt; try { [Environment]::CurrentDirectory = (Get-Location -PSProvider FileSystem).ProviderPath } catch {}; $shown }";

#[cfg(windows)]
fn powershell_encoded(script: &str) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = chunk.iter().enumerate().fold(0u32, |acc, (i, b)| acc | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() { TABLE[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

fn default_shell() -> String {
    #[cfg(windows)]
    {
        "powershell.exe".into()
    }
    #[cfg(not(windows))]
    {
        std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into())
    }
}

pub type SharedTerminalManager = Arc<Mutex<TerminalManager>>;

#[cfg(test)]
mod decode_tests {
    use super::decode_stream;

    #[test]
    fn a_glyph_split_across_two_reads_survives_the_seam() {
        let mut carry = Vec::new();
        assert_eq!(decode_stream(&mut carry, &[0xE2, 0x94]), ""); // held, not corrupted
        assert_eq!(decode_stream(&mut carry, &[0x80]), "─"); // completed cleanly
        assert!(carry.is_empty());
    }

    #[test]
    fn a_read_ending_mid_character_emits_the_finished_part_and_holds_the_rest() {
        let mut carry = Vec::new();
        assert_eq!(decode_stream(&mut carry, &[b'a', b'b', 0xE2, 0x9D]), "ab");
        assert_eq!(decode_stream(&mut carry, &[0xAF, b'c']), "❯c");
        assert!(carry.is_empty());
    }

    #[test]
    fn genuinely_invalid_bytes_become_one_replacement_and_do_not_eat_what_follows() {
        let mut carry = Vec::new();
        assert_eq!(decode_stream(&mut carry, &[0xFF, b'A']), "\u{FFFD}A");
        assert!(carry.is_empty());
    }

    #[test]
    fn plain_ascii_passes_through_untouched() {
        let mut carry = Vec::new();
        assert_eq!(decode_stream(&mut carry, b"hello\r\n"), "hello\r\n");
        assert!(carry.is_empty());
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    #[test]
    fn owns_a_real_pty_without_tmux() {
        let (tx, rx) = mpsc::channel();
        let sink: TerminalSink = Arc::new(move |chunk| {
            let _ = tx.send(chunk);
        });
        let mut manager = TerminalManager::default();
        let id = manager.open(std::env::temp_dir(), 80, 24, sink).unwrap();
        manager.write(&id, "printf 'PANEL_PTY_OK\\n'\n").unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while Instant::now() < deadline && !output.contains("PANEL_PTY_OK") {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(250)) {
                output.push_str(&chunk.data);
            }
        }
        manager.close(&id).unwrap();
        assert!(
            output.contains("PANEL_PTY_OK"),
            "PTY output was {output:?}"
        );
    }

    #[test]
    fn the_spawned_process_inherits_the_panel_environment() {
        let (tx, rx) = mpsc::channel();
        let sink: TerminalSink = Arc::new(move |chunk| {
            let _ = tx.send(chunk);
        });
        let mut manager = TerminalManager::default();
        let spec = SpawnSpec::shell(std::env::temp_dir(), 80, 24)
            .run(
                "sh",
                vec!["-c".into(), "printf 'PORT=%s\\n' \"$PANEL_PORT\"".into()],
            )
            .with_env("PANEL_PORT", "54321");
        let id = manager.spawn(spec, sink).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while Instant::now() < deadline && !output.contains("PORT=") {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(250)) {
                output.push_str(&chunk.data);
            }
        }
        manager.close(&id).unwrap();
        assert!(output.contains("PORT=54321"), "PTY output was {output:?}");
    }

    #[test]
    fn closing_a_terminal_ends_what_its_process_started() {
        let (tx, rx) = mpsc::channel();
        let sink: TerminalSink = Arc::new(move |chunk| {
            let _ = tx.send(chunk);
        });
        let mut manager = TerminalManager::default();
        let spec = SpawnSpec::shell(std::env::temp_dir(), 80, 24).run(
            "sh",
            vec![
                "-c".into(),
                "set -m; nohup sleep 300 >/dev/null 2>&1 & printf 'LEFT=%s\\n' $!; wait".into(),
            ],
        );
        let id = manager.spawn(spec, sink).unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut output = String::new();
        while Instant::now() < deadline && !output.contains('\n') {
            if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(250)) {
                output.push_str(&chunk.data);
            }
        }
        let left: u32 = output
            .split("LEFT=")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|pid| pid.parse().ok())
            .unwrap_or_else(|| panic!("PTY output was {output:?}"));
        manager.close(&id).unwrap();

        let alive = std::process::Command::new("kill")
            .args(["-0", &left.to_string()])
            .output()
            .is_ok_and(|out| out.status.success());
        assert!(!alive, "background process {left} outlived its terminal");
    }

    #[test]
    fn shutdown_checks_distinguish_a_live_process_from_ended_scrollback() {
        let sink: TerminalSink = Arc::new(|_| {});
        let mut manager = TerminalManager::default();
        let live = manager
            .spawn(
                SpawnSpec::shell(std::env::temp_dir(), 80, 24).run("sh", vec![]),
                sink.clone(),
            )
            .unwrap();
        assert!(manager.is_running(&live));

        let ended = manager
            .spawn(
                SpawnSpec::shell(std::env::temp_dir(), 80, 24)
                    .run("sh", vec!["-c".into(), "exit 0".into()]),
                sink,
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && manager.is_running(&ended) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!manager.is_running(&ended));
        manager.close(&live).unwrap();
        manager.close(&ended).unwrap();
    }
}

#[cfg(test)]
mod screen_tests {
    use super::{trim_screen, trim_to_cap, Kept, SCREEN_CAP};

    #[test]
    fn a_viewer_gets_only_what_is_new_and_the_whole_screen_once_it_falls_behind() {
        let mut kept = Kept::default();
        kept.push("hello ", 1);
        let seen = kept.total;
        kept.push("wörld", 2);
        assert_eq!(kept.since(seen), (false, "wörld"));
        assert_eq!(kept.since(kept.total), (false, ""));
        assert_eq!(kept.since(seen + 2), (true, "hello wörld"));
        assert_eq!(kept.since(kept.total + 5), (true, "hello wörld"));
        let line = format!("{}\n", "x".repeat(1023));
        for _ in 0..(SCREEN_CAP * 2 / 1024 + 2) {
            kept.push(&line, 3);
        }
        let (reset, screen) = kept.since(seen);
        assert!(reset && screen.len() <= SCREEN_CAP && screen.starts_with('x'));
        assert_eq!(kept.since(kept.total - 1024), (false, line.as_str()));
    }

    #[test]
    fn kept_screen_trims_in_batches_but_restores_at_most_the_cap() {
        let line = "x".repeat(99) + "\n";
        let mut kept = String::new();
        let mut trims = 0;
        for _ in 0..(SCREEN_CAP * 5 / line.len()) {
            let before = kept.len();
            kept.push_str(&line);
            trim_screen(&mut kept);
            if kept.len() < before {
                trims += 1;
            }
            assert!(kept.len() <= SCREEN_CAP * 2 + line.len());
        }
        assert!(trims <= 5, "trimmed {trims} times");
        let mut tail = kept.clone();
        trim_to_cap(&mut tail);
        assert!(tail.len() <= SCREEN_CAP);
        assert!(tail.starts_with('x') && kept.ends_with(&tail));
    }
}

#[cfg(test)]
mod process_tests {
    use super::ProcessTable;

    #[test]
    fn a_tree_sums_its_whole_family_and_nothing_beside_it() {
        let table = ProcessTable::parse("  10 1 1000\n 11 10 200\n 12 11 30\n 20 1 9999\n 13 10\n");
        let mut below = table.below(10);
        below.sort();
        assert_eq!(below, vec![11, 12, 13]);
        assert_eq!(table.tree_bytes(10), Some((1000 + 200 + 30) * 1024));
        assert_eq!(table.tree_bytes(99), None);
    }

    #[test]
    fn a_running_tool_command_keeps_its_agent_awake_and_an_mcp_server_does_not() {
        let table = ProcessTable::parse(concat!(
            " 10 1 1000 claude\n",
            " 11 10 200 node /opt/mcp/server.js\n",
            " 12 10 50 /bin/zsh -c source /Users/x/.claude/shell-snapshots/snapshot-zsh-1.sh && eval 'vk make'\n",
            " 13 12 900 python3 burn_chunked.py\n",
            " 20 1 1000 claude\n",
            " 21 20 200 node /opt/mcp/server.js\n",
        ));
        assert!(table.runs_tool(10));
        assert!(!table.runs_tool(20));
        assert_eq!(table.tree_bytes(10), Some((1000 + 200 + 50 + 900) * 1024));
    }
}
