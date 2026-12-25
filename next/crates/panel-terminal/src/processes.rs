//! The Windows process list, and waiting for one program to end.

use super::{ProcessTable, Screen};
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

#[link(name = "kernel32")]
extern "system" {
    fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
    fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
    fn GetProcessTimes(process: *mut c_void, made: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
    fn K32GetProcessMemoryInfo(process: *mut c_void, counters: *mut usize, size: u32) -> i32;
    fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn GetSystemTimeAsFileTime(now: *mut u64);
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(process: *mut c_void, class: u32, out: *mut c_void, size: u32, needed: *mut u32) -> i32;
}

const SNAPSHOT_PROCESSES: u32 = 0x2;
const SYNCHRONIZE: u32 = 0x0010_0000;
const QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const FOREVER: u32 = u32::MAX;
const SIGNALLED: u32 = 0;
const COMMAND_LINE: u32 = 60;
const TICKS_A_SECOND: u64 = 10_000_000;
const INVALID_HANDLE: isize = -1;
const WORKING_SET: usize = 2;

/// PROCESSENTRY32W.
#[repr(C)]
struct Entry {
    size: u32,
    usage: u32,
    pid: u32,
    heap: usize,
    module: u32,
    threads: u32,
    parent: u32,
    priority: i32,
    flags: u32,
    name: [u16; 260],
}

struct Handle(isize);

impl Handle {
    fn open(access: u32, pid: u32) -> Option<Self> {
        let handle = unsafe { OpenProcess(access, 0, pid) };
        (!handle.is_null()).then_some(Handle(handle as isize))
    }

    fn made(&self) -> Option<u64> {
        self.times().map(|(made, _)| made)
    }

    /// When it started and the processor time it has used, both in 100 ns ticks.
    fn times(&self) -> Option<(u64, u64)> {
        let (mut made, mut ended, mut kernel, mut user) = (0, 0, 0, 0);
        (unsafe { GetProcessTimes(self.0 as _, &mut made, &mut ended, &mut kernel, &mut user) } != 0)
            .then_some((made, kernel + user))
    }

    fn command_line(&self) -> Option<String> {
        let mut needed = 0u32;
        unsafe { NtQueryInformationProcess(self.0 as _, COMMAND_LINE, std::ptr::null_mut(), 0, &mut needed) };
        if needed == 0 {
            return None;
        }
        // A UNICODE_STRING, then the text it points at. u64 keeps the buffer aligned for the pointer.
        let mut buffer = vec![0u64; (needed as usize).div_ceil(8).max(2)];
        let size = (buffer.len() * 8) as u32;
        let status = unsafe { NtQueryInformationProcess(self.0 as _, COMMAND_LINE, buffer.as_mut_ptr().cast(), size, &mut needed) };
        if status < 0 {
            return None;
        }
        let bytes = unsafe { *buffer.as_ptr().cast::<u16>() } as usize;
        let text = unsafe { *buffer.as_ptr().cast::<*const u16>().add(1) };
        if text.is_null() {
            return None;
        }
        Some(String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(text, bytes / 2) }))
    }

    fn resident(&self) -> Option<u64> {
        let mut counters = [0usize; 9];
        let size = std::mem::size_of_val(&counters) as u32;
        (unsafe { K32GetProcessMemoryInfo(self.0 as _, counters.as_mut_ptr(), size) } != 0)
            .then_some(counters[WORKING_SET] as u64)
    }

    /// Waits until the process ends. False when Windows could not wait, which says nothing about the process.
    /// It takes the whole handle on purpose: a closure that reads only `.0` copies the number, and the handle
    /// is closed before the wait begins. Every live agent then showed as "session ended" within a second.
    fn wait_for_end(self) -> bool {
        (unsafe { WaitForSingleObject(self.0 as _, FOREVER) }) == SIGNALLED
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0 as _) };
    }
}

/// One running program, as `ps` would tell it on a Mac.
pub struct Program {
    pub pid: u32,
    /// 0 when the parent is gone and its number now belongs to a stranger.
    pub parent: u32,
    pub age_s: Option<u64>,
    /// Processor time used so far, in milliseconds.
    pub cpu_ms: u64,
    /// As it was typed. The file name alone when Windows does not let us read it.
    pub command_line: String,
}

pub fn programs() -> Vec<Program> {
    let Some(table) = table() else { return Vec::new() };
    let mut parent_of = HashMap::new();
    for (&parent, children) in &table.children {
        parent_of.extend(children.iter().map(|&child| (child, parent)));
    }
    let mut now = 0u64;
    unsafe { GetSystemTimeAsFileTime(&mut now) };
    table
        .commands
        .into_iter()
        .map(|(pid, name)| {
            let process = Handle::open(QUERY_LIMITED_INFORMATION, pid);
            let times = process.as_ref().and_then(Handle::times);
            Program {
                pid,
                parent: parent_of.get(&pid).copied().unwrap_or(0),
                age_s: times.map(|(made, _)| now.saturating_sub(made) / TICKS_A_SECOND),
                cpu_ms: times.map_or(0, |(_, used)| used / (TICKS_A_SECOND / 1000)),
                command_line: process.and_then(|process| process.command_line()).filter(|line| !line.is_empty()).unwrap_or(name),
            }
        })
        .collect()
}

pub(crate) fn table() -> Option<ProcessTable> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(SNAPSHOT_PROCESSES, 0) };
    if snapshot as isize == INVALID_HANDLE {
        return None;
    }
    let snapshot = Handle(snapshot as isize);
    let mut entry: Entry = unsafe { std::mem::zeroed() };
    entry.size = std::mem::size_of::<Entry>() as u32;
    let mut table = ProcessTable::default();
    let mut made: HashMap<u32, u64> = HashMap::new();
    let mut parents = Vec::new();
    let mut more = unsafe { Process32FirstW(snapshot.0 as _, &mut entry) } != 0;
    while more {
        let length = entry.name.iter().position(|&unit| unit == 0).unwrap_or(entry.name.len());
        table.commands.insert(entry.pid, String::from_utf16_lossy(&entry.name[..length]));
        if let Some(process) = Handle::open(QUERY_LIMITED_INFORMATION, entry.pid) {
            made.extend(process.made().map(|at| (entry.pid, at)));
            table.resident.extend(process.resident().map(|bytes| (entry.pid, bytes)));
        }
        parents.push((entry.pid, entry.parent));
        more = unsafe { Process32NextW(snapshot.0 as _, &mut entry) } != 0;
    }
    for (pid, parent) in parents {
        // Windows reuses process numbers: a "parent" younger than its child is a stranger.
        let stranger = made.get(&parent).zip(made.get(&pid)).is_some_and(|(parent, child)| parent > child);
        if pid != parent && !stranger {
            table.children.entry(parent).or_default().push(pid);
        }
    }
    Some(table)
}

/// Say the terminal ended once its program has. A Windows console host outlives its program and
/// holds the output open, so the reader never sees an end the way it does on a Unix pty.
pub(crate) fn tell_when_ended(pid: u32, screen: Arc<Screen>) {
    let Some(program) = Handle::open(SYNCHRONIZE, pid) else { return };
    thread::spawn(move || {
        if !program.wait_for_end() {
            return;
        }
        // The host still paints the last lines after the program is gone: wait until it is quiet.
        let painted = || screen.lock().map_or(0, |kept| kept.total);
        let mut seen = painted();
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(200));
            let now = painted();
            if now == seen {
                break;
            }
            seen = now;
        }
        screen.end();
    });
}
