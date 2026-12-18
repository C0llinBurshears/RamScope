//! Everything else Task Manager can do: process actions (suspend, priority,
//! affinity, efficiency mode, end tree, properties), friendly names and owners,
//! services, startup apps, "Run new task", replacing Task Manager on
//! Ctrl+Shift+Esc, starting with Windows, and keeping a single window.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use crate::sys::{self, Proc};
use std::collections::HashMap;
use std::ffi::c_void;

type HANDLE = *mut c_void;
type BOOL = i32;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

fn from_wide_buf(b: &[u16]) -> String {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    String::from_utf16_lossy(&b[..n])
}

fn hkcu() -> HANDLE {
    (0x8000_0001u32 as i32 as isize) as HANDLE
}
fn hklm() -> HANDLE {
    (0x8000_0002u32 as i32 as isize) as HANDLE
}

// ---------------------------------------------------------------- raw FFI ---

#[repr(C)]
struct PowerThrottling {
    Version: u32,
    ControlMask: u32,
    StateMask: u32,
}

#[repr(C)]
struct SHELLEXECUTEINFOW {
    cbSize: u32,
    fMask: u32,
    hwnd: HANDLE,
    lpVerb: *const u16,
    lpFile: *const u16,
    lpParameters: *const u16,
    lpDirectory: *const u16,
    nShow: i32,
    hInstApp: HANDLE,
    lpIDList: *mut c_void,
    lpClass: *const u16,
    hkeyClass: HANDLE,
    dwHotKey: u32,
    hIcon: HANDLE,
    hProcess: HANDLE,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SERVICE_STATUS_PROCESS {
    dwServiceType: u32,
    dwCurrentState: u32,
    dwControlsAccepted: u32,
    dwWin32ExitCode: u32,
    dwServiceSpecificExitCode: u32,
    dwCheckPoint: u32,
    dwWaitHint: u32,
    dwProcessId: u32,
    dwServiceFlags: u32,
}

#[repr(C)]
struct ENUM_SERVICE_STATUS_PROCESSW {
    lpServiceName: *const u16,
    lpDisplayName: *const u16,
    status: SERVICE_STATUS_PROCESS,
}

#[repr(C)]
#[derive(Default)]
struct SERVICE_STATUS {
    a: [u32; 7],
}

const _: () = assert!(std::mem::size_of::<SHELLEXECUTEINFOW>() == 112);
const _: () = assert!(std::mem::size_of::<ENUM_SERVICE_STATUS_PROCESSW>() == 56);

#[cfg_attr(windows, link(name = "ntdll"))]
extern "system" {
    fn NtSuspendProcess(h: HANDLE) -> i32;
    fn NtResumeProcess(h: HANDLE) -> i32;
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn GetLastError() -> u32;
    fn GetPriorityClass(h: HANDLE) -> u32;
    fn SetPriorityClass(h: HANDLE, class: u32) -> BOOL;
    fn GetProcessAffinityMask(h: HANDLE, proc_mask: *mut usize, sys_mask: *mut usize) -> BOOL;
    fn SetProcessAffinityMask(h: HANDLE, mask: usize) -> BOOL;
    fn SetProcessInformation(h: HANDLE, class: u32, info: *const c_void, size: u32) -> BOOL;
    fn GetProcessInformation(h: HANDLE, class: u32, info: *mut c_void, size: u32) -> BOOL;
    fn CreateMutexW(attrs: *const c_void, initial_owner: BOOL, name: *const u16) -> HANDLE;
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, size: u32) -> u32;
    fn GetModuleFileNameW(module: HANDLE, buf: *mut u16, size: u32) -> u32;
}

#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(HANDLE, isize) -> BOOL, lparam: isize) -> BOOL;
    fn GetWindowThreadProcessId(hwnd: HANDLE, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: HANDLE) -> BOOL;
    fn GetWindow(hwnd: HANDLE, cmd: u32) -> HANDLE;
    fn GetWindowTextW(hwnd: HANDLE, buf: *mut u16, max: i32) -> i32;
    fn IsHungAppWindow(hwnd: HANDLE) -> BOOL;
    fn FindWindowW(class: *const u16, title: *const u16) -> HANDLE;
    fn ShowWindow(hwnd: HANDLE, cmd: i32) -> BOOL;
    fn SetForegroundWindow(hwnd: HANDLE) -> BOOL;
}

#[cfg_attr(windows, link(name = "shell32"))]
extern "system" {
    fn ShellExecuteW(hwnd: HANDLE, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> HANDLE;
    fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> BOOL;
}

#[cfg_attr(windows, link(name = "version"))]
extern "system" {
    fn GetFileVersionInfoSizeW(file: *const u16, handle: *mut u32) -> u32;
    fn GetFileVersionInfoW(file: *const u16, handle: u32, len: u32, data: *mut c_void) -> BOOL;
    fn VerQueryValueW(block: *const c_void, sub: *const u16, out: *mut *mut c_void, len: *mut u32) -> BOOL;
}

#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    fn OpenProcessToken(process: HANDLE, access: u32, token: *mut HANDLE) -> BOOL;
    fn GetTokenInformation(token: HANDLE, class: u32, info: *mut c_void, len: u32, ret: *mut u32) -> BOOL;
    fn LookupAccountSidW(sys: *const u16, sid: *mut c_void, name: *mut u16, name_len: *mut u32, dom: *mut u16, dom_len: *mut u32, usage: *mut u32) -> BOOL;
    fn OpenSCManagerW(machine: *const u16, db: *const u16, access: u32) -> HANDLE;
    fn EnumServicesStatusExW(
        scm: HANDLE,
        level: u32,
        kind: u32,
        state: u32,
        buf: *mut u8,
        size: u32,
        needed: *mut u32,
        returned: *mut u32,
        resume: *mut u32,
        group: *const u16,
    ) -> BOOL;
    fn OpenServiceW(scm: HANDLE, name: *const u16, access: u32) -> HANDLE;
    fn QueryServiceConfigW(svc: HANDLE, cfg: *mut u8, size: u32, needed: *mut u32) -> BOOL;
    fn QueryServiceStatusEx(svc: HANDLE, level: u32, buf: *mut u8, size: u32, needed: *mut u32) -> BOOL;
    fn StartServiceW(svc: HANDLE, argc: u32, argv: *const *const u16) -> BOOL;
    fn ControlService(svc: HANDLE, control: u32, status: *mut SERVICE_STATUS) -> BOOL;
    fn CloseServiceHandle(h: HANDLE) -> BOOL;
    fn RegOpenKeyExW(root: HANDLE, sub: *const u16, opts: u32, access: u32, out: *mut HANDLE) -> i32;
    fn RegEnumValueW(
        key: HANDLE,
        index: u32,
        name: *mut u16,
        name_len: *mut u32,
        reserved: *mut u32,
        kind: *mut u32,
        data: *mut u8,
        data_len: *mut u32,
    ) -> i32;
    fn RegCloseKey(key: HANDLE) -> i32;
    fn RegGetValueW(root: HANDLE, sub: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut c_void, cb: *mut u32) -> i32;
    fn RegSetKeyValueW(root: HANDLE, sub: *const u16, value: *const u16, kind: u32, data: *const c_void, cb: u32) -> i32;
    fn RegDeleteKeyValueW(root: HANDLE, sub: *const u16, value: *const u16) -> i32;
}

fn explain(code: u32) -> String {
    match code {
        5 => "Access denied. Try \"Restart as admin\" (some Windows processes are protected even then).".into(),
        87 => "That process has already exited.".into(),
        1051 => "Other running services depend on it; stop those first.".into(),
        1056 => "It's already running.".into(),
        1058 => "It's disabled, so it can't start.".into(),
        1062 => "It isn't running.".into(),
        c => format!("Windows error {c}"),
    }
}

fn with_process<T>(pid: u32, access: u32, f: impl FnOnce(HANDLE) -> Result<T, String>) -> Result<T, String> {
    unsafe {
        let h = OpenProcess(access, 0, pid);
        if h.is_null() {
            return Err(explain(GetLastError()));
        }
        let r = f(h);
        CloseHandle(h);
        r
    }
}

const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_SET_INFORMATION: u32 = 0x0200;
const PROCESS_SUSPEND_RESUME: u32 = 0x0800;

// ---------------------------------------------------------- process actions ---

pub fn suspend(pid: u32) -> Result<(), String> {
    with_process(pid, PROCESS_SUSPEND_RESUME, |h| {
        let st = unsafe { NtSuspendProcess(h) };
        if st < 0 { Err(format!("Windows refused (0x{:08X}).", st as u32)) } else { Ok(()) }
    })
}

pub fn resume(pid: u32) -> Result<(), String> {
    with_process(pid, PROCESS_SUSPEND_RESUME, |h| {
        let st = unsafe { NtResumeProcess(h) };
        if st < 0 { Err(format!("Windows refused (0x{:08X}).", st as u32)) } else { Ok(()) }
    })
}

/// Priority levels Task Manager offers (Realtime left out on purpose: it can freeze the PC).
pub const PRIORITIES: [(&str, u32); 5] = [
    ("High", 0x80),
    ("Above normal", 0x8000),
    ("Normal", 0x20),
    ("Below normal", 0x4000),
    ("Low", 0x40),
];

pub fn priority_name(class: u32) -> &'static str {
    match class {
        0x100 => "Realtime",
        0x80 => "High",
        0x8000 => "Above normal",
        0x20 => "Normal",
        0x4000 => "Below normal",
        0x40 => "Low",
        _ => "?",
    }
}

pub fn get_priority(pid: u32) -> Option<u32> {
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION, |h| {
        let c = unsafe { GetPriorityClass(h) };
        if c == 0 { Err(String::new()) } else { Ok(c) }
    })
    .ok()
}

pub fn set_priority(pid: u32, class: u32) -> Result<(), String> {
    with_process(pid, PROCESS_SET_INFORMATION, |h| {
        if unsafe { SetPriorityClass(h, class) } == 0 { Err(explain(unsafe { GetLastError() })) } else { Ok(()) }
    })
}

/// (this process's CPU mask, all CPUs mask)
pub fn get_affinity(pid: u32) -> Option<(usize, usize)> {
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION, |h| {
        let (mut p, mut s) = (0usize, 0usize);
        if unsafe { GetProcessAffinityMask(h, &mut p, &mut s) } == 0 { Err(String::new()) } else { Ok((p, s)) }
    })
    .ok()
}

pub fn set_affinity(pid: u32, mask: usize) -> Result<(), String> {
    if mask == 0 {
        return Err("Pick at least one CPU.".into());
    }
    with_process(pid, PROCESS_SET_INFORMATION, |h| {
        if unsafe { SetProcessAffinityMask(h, mask) } == 0 { Err(explain(unsafe { GetLastError() })) } else { Ok(()) }
    })
}

const PROCESS_POWER_THROTTLING: u32 = 4;

pub fn efficiency_mode(pid: u32) -> Option<bool> {
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION, |h| {
        let mut st = PowerThrottling { Version: 1, ControlMask: 0, StateMask: 0 };
        let ok = unsafe { GetProcessInformation(h, PROCESS_POWER_THROTTLING, &mut st as *mut _ as *mut c_void, 12) };
        if ok == 0 { Err(String::new()) } else { Ok(st.ControlMask & 1 != 0 && st.StateMask & 1 != 0) }
    })
    .ok()
}

/// Same as Task Manager's Efficiency mode: low priority + power throttling (EcoQoS).
pub fn set_efficiency_mode(pid: u32, on: bool) -> Result<(), String> {
    with_process(pid, PROCESS_SET_INFORMATION, |h| {
        let st = PowerThrottling { Version: 1, ControlMask: 1, StateMask: if on { 1 } else { 0 } };
        unsafe {
            if SetProcessInformation(h, PROCESS_POWER_THROTTLING, &st as *const _ as *const c_void, 12) == 0 {
                return Err(explain(GetLastError()));
            }
            SetPriorityClass(h, if on { 0x40 } else { 0x20 });
        }
        Ok(())
    })
}

/// End a process and everything it started (children first).
pub fn kill_tree(pid: u32, procs: &[Proc]) -> (usize, Option<String>) {
    let Some(root) = procs.iter().find(|p| p.pid == pid) else { return (0, Some("It already exited.".into())) };
    let mut order = vec![root];
    let mut i = 0;
    while i < order.len() {
        let parent = order[i];
        for c in procs {
            // A child must be younger than its parent (PIDs get reused).
            if c.parent_pid == parent.pid && c.create_time >= parent.create_time && c.pid != parent.pid && c.pid > 4 {
                order.push(c);
            }
        }
        i += 1;
    }
    let mut ended = 0;
    let mut err = None;
    for p in order.iter().rev() {
        match sys::kill(p.pid) {
            Ok(()) => ended += 1,
            Err(e) => err = Some(e),
        }
    }
    (ended, err)
}

pub fn restart_explorer() {
    std::thread::spawn(|| {
        for p in sys::processes().iter().filter(|p| p.name.eq_ignore_ascii_case("explorer.exe")) {
            let _ = sys::kill(p.pid);
        }
        std::thread::sleep(std::time::Duration::from_millis(1500));
        let running = sys::processes().iter().any(|p| p.name.eq_ignore_ascii_case("explorer.exe"));
        if !running {
            let _ = std::process::Command::new("explorer.exe").spawn();
        }
    });
}

/// Windows' file Properties dialog. Must be called from the window's thread.
pub fn show_properties(path: &str) {
    let verb = wide("properties");
    let file = wide(path);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = 0x0000_000C; // SEE_MASK_INVOKEIDLIST
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.nShow = 1;
    unsafe {
        ShellExecuteExW(&mut info);
    }
}

pub fn open_url(url: &str) {
    let (op, u) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), u.as_ptr(), std::ptr::null(), std::ptr::null(), 1);
    }
}

pub fn search_online(name: &str, desc: &str) {
    let q = if desc.is_empty() { name.to_string() } else { format!("{name} {desc}") };
    let enc: String = q
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            b' ' => "+".into(),
            _ => format!("%{b:02X}"),
        })
        .collect();
    open_url(&format!("https://www.bing.com/search?q={enc}"));
}

/// Run new task. `cmd` can be a program, a file, a folder or a URL, with arguments.
pub fn run_task(cmd: &str, admin: bool) -> Result<(), String> {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return Err("Type something to run.".into());
    }
    let (file, args) = if let Some(rest) = cmd.strip_prefix('"') {
        match rest.find('"') {
            Some(i) => (&rest[..i], rest[i + 1..].trim()),
            None => (rest, ""),
        }
    } else {
        match cmd.find(' ') {
            Some(i) => (&cmd[..i], cmd[i + 1..].trim()),
            None => (cmd, ""),
        }
    };
    let (op, f, a) = (wide(if admin { "runas" } else { "open" }), wide(file), wide(args));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            f.as_ptr(),
            if args.is_empty() { std::ptr::null() } else { a.as_ptr() },
            std::ptr::null(),
            1,
        )
    } as usize;
    match r {
        r if r > 32 => Ok(()),
        2 | 3 => Err(format!("Windows can't find \"{file}\".")),
        5 => Err("Access denied (or the admin prompt was cancelled).".into()),
        r => Err(format!("Couldn't run it (code {r}).")),
    }
}

// ------------------------------------------------ windows of each process ---

pub struct WinInfo {
    pub title: String,
    pub hung: bool,
}

/// Main window title (and "Not responding") for every process that has one.
pub fn windows_by_pid() -> HashMap<u32, WinInfo> {
    unsafe extern "system" fn cb(hwnd: HANDLE, l: isize) -> BOOL {
        let map = &mut *(l as *mut HashMap<u32, WinInfo>);
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, 4).is_null() {
            return 1;
        }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n <= 0 {
            return 1;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let hung = IsHungAppWindow(hwnd) != 0;
        let e = map.entry(pid).or_insert(WinInfo { title: String::from_utf16_lossy(&buf[..n as usize]), hung: false });
        e.hung |= hung;
        1
    }
    let mut map: HashMap<u32, WinInfo> = HashMap::new();
    unsafe {
        EnumWindows(cb, &mut map as *mut _ as isize);
    }
    map
}

// --------------------------------------------- friendly name, publisher, user ---

#[derive(Clone, Default)]
pub struct FileInfo {
    pub description: String,
    pub company: String,
}

pub fn file_info(path: &str) -> FileInfo {
    let w = wide(path);
    let mut out = FileInfo::default();
    unsafe {
        let mut h = 0u32;
        let size = GetFileVersionInfoSizeW(w.as_ptr(), &mut h);
        if size == 0 {
            return out;
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as *mut c_void) == 0 {
            return out;
        }
        let mut langs: Vec<String> = Vec::new();
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        let tr = wide("\\VarFileInfo\\Translation");
        if VerQueryValueW(buf.as_ptr() as *const c_void, tr.as_ptr(), &mut p, &mut len) != 0 && len >= 4 {
            let pairs = std::slice::from_raw_parts(p as *const u16, (len / 2) as usize);
            for c in pairs.chunks(2) {
                if c.len() == 2 {
                    langs.push(format!("{:04x}{:04x}", c[0], c[1]));
                }
            }
        }
        langs.extend(["040904b0".to_string(), "040904e4".to_string(), "000004b0".to_string()]);
        let get = |lang: &str, key: &str| -> Option<String> {
            let sub = wide(&format!("\\StringFileInfo\\{lang}\\{key}"));
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut len = 0u32;
            if VerQueryValueW(buf.as_ptr() as *const c_void, sub.as_ptr(), &mut p, &mut len) == 0 || len == 0 {
                return None;
            }
            let s = from_wide_ptr(p as *const u16).trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        for l in &langs {
            if out.description.is_empty() {
                out.description = get(l, "FileDescription").unwrap_or_default();
            }
            if out.company.is_empty() {
                out.company = get(l, "CompanyName").unwrap_or_default();
            }
        }
    }
    out
}

/// Which account a process runs as (e.g. "Collin", "SYSTEM", "LOCAL SERVICE").
pub fn process_user(pid: u32) -> Option<String> {
    with_process(pid, PROCESS_QUERY_LIMITED_INFORMATION, |h| unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(h, 0x0008, &mut token) == 0 {
            return Err(String::new());
        }
        let mut buf = [0u64; 64];
        let mut ret = 0u32;
        let ok = GetTokenInformation(token, 1, buf.as_mut_ptr() as *mut c_void, 512, &mut ret);
        CloseHandle(token);
        if ok == 0 {
            return Err(String::new());
        }
        let sid = buf[0] as usize as *mut c_void;
        let mut name = [0u16; 256];
        let mut dom = [0u16; 256];
        let (mut nl, mut dl, mut use_) = (256u32, 256u32, 0u32);
        if LookupAccountSidW(std::ptr::null(), sid, name.as_mut_ptr(), &mut nl, dom.as_mut_ptr(), &mut dl, &mut use_) == 0 {
            return Err(String::new());
        }
        Ok(from_wide_buf(&name))
    })
    .ok()
}

// ----------------------------------------------------------------- services ---

#[derive(Clone)]
pub struct Service {
    pub name: String,
    pub display: String,
    pub state: u32,
    pub pid: u32,
    pub start_type: Option<u32>,
    pub can_stop: bool,
}

pub fn state_name(s: u32) -> &'static str {
    match s {
        1 => "Stopped",
        2 => "Starting",
        3 => "Stopping",
        4 => "Running",
        5 => "Resuming",
        6 => "Pausing",
        7 => "Paused",
        _ => "?",
    }
}

pub fn start_type_name(t: u32) -> &'static str {
    match t {
        0 | 1 => "Boot / System",
        2 => "Automatic",
        3 => "Manual",
        4 => "Disabled",
        _ => "?",
    }
}

pub fn services(with_start_type: bool) -> Vec<Service> {
    let mut out = Vec::new();
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0x0001 | 0x0004);
        if scm.is_null() {
            return out;
        }
        let mut buf: Vec<u64> = vec![0; 64 * 1024 / 8];
        let mut resume = 0u32;
        loop {
            let (mut needed, mut count) = (0u32, 0u32);
            let ok = EnumServicesStatusExW(
                scm,
                0,
                0x30,
                3,
                buf.as_mut_ptr() as *mut u8,
                (buf.len() * 8) as u32,
                &mut needed,
                &mut count,
                &mut resume,
                std::ptr::null(),
            );
            let err = GetLastError();
            let items = buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW;
            for i in 0..count as usize {
                let e = &*items.add(i);
                out.push(Service {
                    name: from_wide_ptr(e.lpServiceName),
                    display: from_wide_ptr(e.lpDisplayName),
                    state: e.status.dwCurrentState,
                    pid: e.status.dwProcessId,
                    start_type: None,
                    can_stop: e.status.dwControlsAccepted & 1 != 0,
                });
            }
            if ok != 0 {
                break;
            }
            if err != 234 {
                break; // not ERROR_MORE_DATA
            }
            if needed as usize > buf.len() * 8 {
                buf.resize(needed as usize / 8 + 1, 0);
            }
        }
        if with_start_type {
            for s in out.iter_mut() {
                let n = wide(&s.name);
                let h = OpenServiceW(scm, n.as_ptr(), 0x0001);
                if h.is_null() {
                    continue;
                }
                let mut cfg = [0u64; 1024];
                let mut needed = 0u32;
                if QueryServiceConfigW(h, cfg.as_mut_ptr() as *mut u8, 8192, &mut needed) != 0 {
                    s.start_type = Some((cfg[0] >> 32) as u32);
                }
                CloseServiceHandle(h);
            }
        }
        CloseServiceHandle(scm);
    }
    out.sort_by_key(|s| s.display.to_lowercase());
    out
}

fn with_service<T>(name: &str, access: u32, f: impl FnOnce(HANDLE) -> Result<T, String>) -> Result<T, String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), 0x0001);
        if scm.is_null() {
            return Err(explain(GetLastError()));
        }
        let n = wide(name);
        let h = OpenServiceW(scm, n.as_ptr(), access);
        if h.is_null() {
            let e = GetLastError();
            CloseServiceHandle(scm);
            return Err(explain(e));
        }
        let r = f(h);
        CloseServiceHandle(h);
        CloseServiceHandle(scm);
        r
    }
}

pub fn start_service(name: &str) -> Result<(), String> {
    with_service(name, 0x0010, |h| {
        if unsafe { StartServiceW(h, 0, std::ptr::null()) } == 0 { Err(explain(unsafe { GetLastError() })) } else { Ok(()) }
    })
}

pub fn stop_service(name: &str) -> Result<(), String> {
    with_service(name, 0x0020, |h| {
        let mut st = SERVICE_STATUS::default();
        if unsafe { ControlService(h, 1, &mut st) } == 0 { Err(explain(unsafe { GetLastError() })) } else { Ok(()) }
    })
}

fn service_state(name: &str) -> Option<u32> {
    with_service(name, 0x0004, |h| {
        let mut st = SERVICE_STATUS_PROCESS::default();
        let mut needed = 0u32;
        let ok = unsafe {
            QueryServiceStatusEx(h, 0, &mut st as *mut _ as *mut u8, std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32, &mut needed)
        };
        if ok == 0 { Err(String::new()) } else { Ok(st.dwCurrentState) }
    })
    .ok()
}

/// Stop, wait until stopped (up to 20 s), start again. Runs on its own thread.
pub fn restart_service(name: String, done: impl FnOnce(Result<(), String>) + Send + 'static) {
    std::thread::spawn(move || {
        let r = (|| {
            stop_service(&name)?;
            for _ in 0..80 {
                if service_state(&name) == Some(1) {
                    return start_service(&name);
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            Err("It didn't stop within 20 seconds.".into())
        })();
        done(r);
    });
}

// -------------------------------------------------------------- startup apps ---

#[derive(Clone)]
pub struct StartupItem {
    pub name: String,
    pub command: String,
    pub exe: String,
    pub publisher: String,
    pub enabled: bool,
    pub source: &'static str,
    /// Needs admin to change.
    pub machine_wide: bool,
    approved_root_hklm: bool,
    approved_key: &'static str,
    approved_value: String,
}

const APPROVED: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved\\";

fn expand_env(s: &str) -> String {
    let w = wide(s);
    let mut buf = vec![0u16; 2048];
    let n = unsafe { ExpandEnvironmentStringsW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    from_wide_buf(&buf)
}

fn exe_from_command(cmd: &str) -> String {
    let c = expand_env(cmd.trim());
    if let Some(rest) = c.strip_prefix('"') {
        return rest.split('"').next().unwrap_or("").to_string();
    }
    let lower = c.to_lowercase();
    match lower.find(".exe") {
        Some(i) => c[..i + 4].to_string(),
        None => c.split(' ').next().unwrap_or("").to_string(),
    }
}

fn approved_enabled(hklm_root: bool, key: &str, value: &str) -> bool {
    let k = wide(&format!("{APPROVED}{key}"));
    let v = wide(value);
    let mut data = [0u8; 16];
    let mut cb = 16u32;
    let root = if hklm_root { hklm() } else { hkcu() };
    let r = unsafe { RegGetValueW(root, k.as_ptr(), v.as_ptr(), 0x0000_0008, std::ptr::null_mut(), data.as_mut_ptr() as *mut c_void, &mut cb) };
    if r != 0 || cb == 0 {
        return true; // no entry = enabled
    }
    data[0] & 1 == 0 // 02 / 06 = enabled, 03 / 07 = disabled
}

fn reg_values(root: HANDLE, sub: &str, wow64_32: bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let s = wide(sub);
    let access = 0x2_0019 | if wow64_32 { 0x0200 } else { 0x0100 };
    let mut key: HANDLE = std::ptr::null_mut();
    unsafe {
        if RegOpenKeyExW(root, s.as_ptr(), 0, access, &mut key) != 0 {
            return out;
        }
        for i in 0.. {
            let mut name = [0u16; 512];
            let mut nl = name.len() as u32;
            let mut data = [0u16; 2048];
            let mut dl = (data.len() * 2) as u32;
            let mut kind = 0u32;
            let r = RegEnumValueW(key, i, name.as_mut_ptr(), &mut nl, std::ptr::null_mut(), &mut kind, data.as_mut_ptr() as *mut u8, &mut dl);
            if r == 259 {
                break;
            }
            if r != 0 || !(kind == 1 || kind == 2) {
                continue;
            }
            out.push((String::from_utf16_lossy(&name[..nl as usize]), from_wide_buf(&data)));
        }
        RegCloseKey(key);
    }
    out
}

pub fn startup_items() -> Vec<StartupItem> {
    let mut out = Vec::new();
    let run = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    let sources: [(bool, bool, &'static str, &'static str); 3] = [
        (false, false, "Run", "Your account (registry)"),
        (true, false, "Run", "All users (registry)"),
        (true, true, "Run32", "All users, 32-bit (registry)"),
    ];
    for (machine, wow, approved_key, label) in sources {
        let root = if machine { hklm() } else { hkcu() };
        for (name, cmd) in reg_values(root, run, wow) {
            let exe = exe_from_command(&cmd);
            out.push(StartupItem {
                enabled: approved_enabled(machine, approved_key, &name),
                publisher: file_info(&exe).company,
                name,
                command: cmd,
                exe,
                source: label,
                machine_wide: machine,
                approved_root_hklm: machine,
                approved_key,
                approved_value: String::new(),
            });
        }
    }
    let folders = [
        (std::env::var("APPDATA").ok().map(|a| format!("{a}\\Microsoft\\Windows\\Start Menu\\Programs\\Startup")), false, "Your Startup folder"),
        (std::env::var("ProgramData").ok().map(|a| format!("{a}\\Microsoft\\Windows\\Start Menu\\Programs\\StartUp")), true, "All users' Startup folder"),
    ];
    for (dir, machine, label) in folders {
        let Some(dir) = dir else { continue };
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let file = e.file_name().to_string_lossy().to_string();
            if file.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let path = e.path().display().to_string();
            out.push(StartupItem {
                enabled: approved_enabled(machine, "StartupFolder", &file),
                name: file.trim_end_matches(".lnk").to_string(),
                command: path.clone(),
                exe: path,
                publisher: String::new(),
                source: label,
                machine_wide: machine,
                approved_root_hklm: machine,
                approved_key: "StartupFolder",
                approved_value: file,
            });
        }
    }
    for i in out.iter_mut() {
        if i.approved_value.is_empty() {
            i.approved_value = i.name.clone();
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

/// Same switch Task Manager's Startup tab flips.
pub fn set_startup_enabled(item: &StartupItem, on: bool) -> Result<(), String> {
    let k = wide(&format!("{APPROVED}{}", item.approved_key));
    let v = wide(&item.approved_value);
    let mut data = [0u8; 12];
    data[0] = if on { 2 } else { 3 };
    let root = if item.approved_root_hklm { hklm() } else { hkcu() };
    let r = unsafe { RegSetKeyValueW(root, k.as_ptr(), v.as_ptr(), 3, data.as_ptr() as *const c_void, 12) };
    match r {
        0 => Ok(()),
        5 => Err("Needs admin (this one starts for all users). Click \"Restart as admin\".".into()),
        e => Err(explain(e as u32)),
    }
}

// --------------------------------------- Ctrl+Shift+Esc, start with Windows ---

const IFEO: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Image File Execution Options\\taskmgr.exe";
const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

pub fn my_exe() -> String {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32) };
    String::from_utf16_lossy(&buf[..n as usize])
}

fn reg_get_string(root: HANDLE, sub: &str, value: &str) -> Option<String> {
    let (k, v) = (wide(sub), wide(value));
    let mut buf = [0u16; 1024];
    let mut cb = (buf.len() * 2) as u32;
    let r = unsafe { RegGetValueW(root, k.as_ptr(), v.as_ptr(), 0x2, std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut cb) };
    (r == 0).then(|| from_wide_buf(&buf))
}

fn reg_set_string(root: HANDLE, sub: &str, value: &str, data: &str) -> i32 {
    let (k, v, d) = (wide(sub), wide(value), wide(data));
    unsafe { RegSetKeyValueW(root, k.as_ptr(), v.as_ptr(), 1, d.as_ptr() as *const c_void, (d.len() * 2) as u32) }
}

fn reg_delete(root: HANDLE, sub: &str, value: &str) -> i32 {
    let (k, v) = (wide(sub), wide(value));
    unsafe { RegDeleteKeyValueW(root, k.as_ptr(), v.as_ptr()) }
}

/// Is RamScope what opens on Ctrl+Shift+Esc?
pub fn replaces_task_manager() -> bool {
    reg_get_string(hklm(), IFEO, "Debugger")
        .map(|d| d.to_lowercase().contains("ramscope"))
        .unwrap_or(false)
}

/// Needs admin. Called directly when elevated, or by the elevated helper.
pub fn set_replace_task_manager(on: bool) -> Result<(), String> {
    let r = if on {
        reg_set_string(hklm(), IFEO, "Debugger", &format!("\"{}\"", my_exe()))
    } else {
        reg_delete(hklm(), IFEO, "Debugger")
    };
    match r {
        0 | 2 => Ok(()),
        5 => Err("needs admin".into()),
        e => Err(explain(e as u32)),
    }
}

/// Ask Windows to run RamScope elevated just to flip the Ctrl+Shift+Esc setting.
pub fn set_replace_task_manager_elevated(on: bool) -> Result<(), String> {
    if sys::is_admin() {
        return set_replace_task_manager(on);
    }
    let (op, exe, args) = (wide("runas"), wide(&my_exe()), wide(if on { "--set-taskmgr on" } else { "--set-taskmgr off" }));
    let r = unsafe { ShellExecuteW(std::ptr::null_mut(), op.as_ptr(), exe.as_ptr(), args.as_ptr(), std::ptr::null(), 0) } as usize;
    if r > 32 { Ok(()) } else { Err("The admin prompt was cancelled.".into()) }
}

pub fn starts_with_windows() -> bool {
    reg_get_string(hkcu(), RUN, "RamScope").is_some()
}

pub fn set_start_with_windows(on: bool) -> Result<(), String> {
    let r = if on {
        reg_set_string(hkcu(), RUN, "RamScope", &format!("\"{}\" --minimized", my_exe()))
    } else {
        reg_delete(hkcu(), RUN, "RamScope")
    };
    if r == 0 || r == 2 { Ok(()) } else { Err(explain(r as u32)) }
}

// -------------------------------------------------------------- one window ---

pub const WINDOW_TITLE: &str = "RamScope Task Manager";

/// Returns false if RamScope is already open (and brings that window to the front).
/// `wait`: we were just relaunched (e.g. as admin), so wait for the old copy to close.
pub fn claim_single_instance(wait: bool) -> bool {
    let name = wide("Local\\RamScopeSingleInstance");
    let tries = if wait { 60 } else { 1 };
    unsafe {
        for _ in 0..tries {
            let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if h.is_null() || GetLastError() != 183 {
                return true; // we're the only one (the handle stays open until exit)
            }
            if !wait {
                break;
            }
            CloseHandle(h);
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        if wait {
            return true;
        }
        let title = wide(WINDOW_TITLE);
        let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, 9); // SW_RESTORE
            SetForegroundWindow(hwnd);
        }
    }
    false
}
