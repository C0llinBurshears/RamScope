//! Talks to Windows directly.
//!
//! The process list comes from `NtQuerySystemInformation(SystemProcessInformation)`,
//! the same call Task Manager and Process Explorer use. It returns *every*
//! process the kernel knows about (System Idle, System, Registry, Memory
//! Compression, Secure System, Vmmem, ...) along with memory counters, and it
//! does not need to open a handle to each process, so it works on protected
//! processes even without admin rights.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use std::ffi::c_void;

// ---------------------------------------------------------------- raw FFI ---

type HANDLE = *mut c_void;
type BOOL = i32;

#[repr(C)]
struct UNICODE_STRING {
    Length: u16,
    MaximumLength: u16,
    Buffer: *mut u16,
}

/// Full x64 layout (the public SDK header hides most of these fields).
#[repr(C)]
struct SYSTEM_PROCESS_INFORMATION {
    NextEntryOffset: u32,
    NumberOfThreads: u32,
    WorkingSetPrivateSize: i64,
    HardFaultCount: u32,
    NumberOfThreadsHighWatermark: u32,
    CycleTime: u64,
    CreateTime: i64,
    UserTime: i64,
    KernelTime: i64,
    ImageName: UNICODE_STRING,
    BasePriority: i32,
    UniqueProcessId: usize,
    InheritedFromUniqueProcessId: usize,
    HandleCount: u32,
    SessionId: u32,
    UniqueProcessKey: usize,
    PeakVirtualSize: usize,
    VirtualSize: usize,
    PageFaultCount: u32,
    PeakWorkingSetSize: usize,
    WorkingSetSize: usize,
    QuotaPeakPagedPoolUsage: usize,
    QuotaPagedPoolUsage: usize,
    QuotaPeakNonPagedPoolUsage: usize,
    QuotaNonPagedPoolUsage: usize,
    PagefileUsage: usize,
    PeakPagefileUsage: usize,
    PrivatePageCount: usize,
    ReadOperationCount: i64,
    WriteOperationCount: i64,
    OtherOperationCount: i64,
    ReadTransferCount: i64,
    WriteTransferCount: i64,
    OtherTransferCount: i64,
}

/// One entry per thread, right after each process record.
#[repr(C)]
struct SYSTEM_THREAD_INFORMATION {
    KernelTime: i64,
    UserTime: i64,
    CreateTime: i64,
    WaitTime: u32,
    StartAddress: usize,
    ClientId: [usize; 2],
    Priority: i32,
    BasePriority: i32,
    ContextSwitches: u32,
    ThreadState: u32,
    WaitReason: u32,
}

#[repr(C)]
#[derive(Default)]
struct PERFORMANCE_INFORMATION {
    cb: u32,
    CommitTotal: usize,
    CommitLimit: usize,
    CommitPeak: usize,
    PhysicalTotal: usize,
    PhysicalAvailable: usize,
    SystemCache: usize,
    KernelTotal: usize,
    KernelPaged: usize,
    KernelNonpaged: usize,
    PageSize: usize,
    HandleCount: u32,
    ProcessCount: u32,
    ThreadCount: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct LUID {
    LowPart: u32,
    HighPart: i32,
}

#[repr(C)]
struct TOKEN_PRIVILEGES {
    PrivilegeCount: u32,
    Luid: LUID,
    Attributes: u32,
}

// Sanity check: this record is 0x100 bytes on 64-bit Windows.
const _: () = assert!(std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>() == 0x100);
const _: () = assert!(std::mem::size_of::<SYSTEM_THREAD_INFORMATION>() == 0x50);

const SYSTEM_PROCESS_INFORMATION_CLASS: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
const PROCESS_TERMINATE: u32 = 0x0001;
const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
const PROCESS_SET_INFORMATION: u32 = 0x0200;
const PROCESS_SET_QUOTA: u32 = 0x0100;
const GW_OWNER: u32 = 4;
const WM_CLOSE: u32 = 0x0010;
const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
const TOKEN_QUERY: u32 = 0x0008;
const SE_PRIVILEGE_ENABLED: u32 = 0x0002;
const SW_SHOWNORMAL: i32 = 1;

#[cfg_attr(windows, link(name = "ntdll"))]
extern "system" {
    fn NtQuerySystemInformation(class: u32, buf: *mut c_void, len: u32, ret_len: *mut u32) -> i32;
    fn NtSetSystemInformation(class: u32, buf: *mut c_void, len: u32) -> i32;
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    fn K32GetPerformanceInfo(info: *mut PERFORMANCE_INFORMATION, cb: u32) -> BOOL;
    fn GetPhysicallyInstalledSystemMemory(total_kb: *mut u64) -> BOOL;
    fn OpenProcess(access: u32, inherit: BOOL, pid: u32) -> HANDLE;
    fn TerminateProcess(h: HANDLE, code: u32) -> BOOL;
    fn CloseHandle(h: HANDLE) -> BOOL;
    fn QueryFullProcessImageNameW(h: HANDLE, flags: u32, buf: *mut u16, size: *mut u32) -> BOOL;
    fn GetLastError() -> u32;
    fn GetCurrentProcess() -> HANDLE;
    fn GetModuleFileNameW(module: HANDLE, buf: *mut u16, size: u32) -> u32;
    fn SetPriorityClass(h: HANDLE, class: u32) -> BOOL;
    fn K32EmptyWorkingSet(h: HANDLE) -> BOOL;
    fn GetLocalTime(t: *mut SYSTEMTIME);
    fn SystemTimeToTzSpecificLocalTime(tz: *const c_void, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> BOOL;
}

#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    fn EnumWindows(cb: unsafe extern "system" fn(HANDLE, isize) -> BOOL, lparam: isize) -> BOOL;
    fn GetWindowThreadProcessId(hwnd: HANDLE, pid: *mut u32) -> u32;
    fn IsWindowVisible(hwnd: HANDLE) -> BOOL;
    fn GetWindow(hwnd: HANDLE, cmd: u32) -> HANDLE;
    fn PostMessageW(hwnd: HANDLE, msg: u32, w: usize, l: isize) -> BOOL;
}

#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    fn OpenProcessToken(process: HANDLE, access: u32, token: *mut HANDLE) -> BOOL;
    fn LookupPrivilegeValueW(system: *const u16, name: *const u16, luid: *mut LUID) -> BOOL;
    fn AdjustTokenPrivileges(
        token: HANDLE,
        disable_all: BOOL,
        new_state: *const TOKEN_PRIVILEGES,
        len: u32,
        prev: *mut c_void,
        ret_len: *mut u32,
    ) -> BOOL;
}

#[cfg_attr(windows, link(name = "shell32"))]
extern "system" {
    fn IsUserAnAdmin() -> BOOL;
    fn ShellExecuteW(
        hwnd: HANDLE,
        op: *const u16,
        file: *const u16,
        params: *const u16,
        dir: *const u16,
        show: i32,
    ) -> HANDLE;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

// ------------------------------------------------------------- safe API ---

#[derive(Clone, Debug)]
pub struct Proc {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub threads: u32,
    pub handles: u32,
    pub session: u32,
    /// RAM only this process is using (what Task Manager calls "Memory").
    pub private_ws: u64,
    /// All RAM the process touches, including DLLs shared with others.
    pub working_set: u64,
    /// Memory the process has reserved (some of it may be in the page file).
    pub commit: u64,
    /// Total CPU time used so far, in 100 ns ticks.
    pub cpu_time: u64,
    /// Used with the PID to tell a new process apart from a reused PID.
    pub create_time: i64,
    /// Every thread is suspended (e.g. a paused Store app, or one you suspended).
    pub suspended: bool,
    /// Total bytes read + written so far (files, disk, devices).
    pub io_bytes: u64,
}

#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct MemInfo {
    pub installed: u64,
    pub usable_total: u64,
    pub available: u64,
    pub standby_cache: u64,
    pub kernel_paged: u64,
    pub kernel_nonpaged: u64,
    pub commit_total: u64,
    pub commit_limit: u64,
    pub handles: u32,
    pub threads: u32,
}

/// Every process on the machine right now.
pub fn processes() -> Vec<Proc> {
    let mut buf: Vec<u64> = vec![0; 512 * 1024 / 8];
    loop {
        let mut needed = 0u32;
        let bytes = (buf.len() * 8) as u32;
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                buf.as_mut_ptr() as *mut c_void,
                bytes,
                &mut needed,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            let want = (needed.max(bytes) as usize + 64 * 1024) / 8 + 1;
            buf.resize(want, 0);
            continue;
        }
        if status < 0 {
            return Vec::new();
        }
        break;
    }

    let mut out = Vec::with_capacity(400);
    let base = buf.as_ptr() as *const u8;
    let mut offset = 0usize;
    loop {
        // SAFETY: the kernel filled `buf` with a chain of these records.
        let p = unsafe { &*(base.add(offset) as *const SYSTEM_PROCESS_INFORMATION) };
        let pid = p.UniqueProcessId as u32;
        let name = if p.ImageName.Buffer.is_null() || p.ImageName.Length == 0 {
            if pid == 0 { "System Idle Process".to_string() } else { format!("<pid {pid}>") }
        } else {
            let s = unsafe {
                std::slice::from_raw_parts(p.ImageName.Buffer, p.ImageName.Length as usize / 2)
            };
            String::from_utf16_lossy(s)
        };
        // Threads follow the process record.
        let threads_ptr = unsafe { base.add(offset + std::mem::size_of::<SYSTEM_PROCESS_INFORMATION>()) }
            as *const SYSTEM_THREAD_INFORMATION;
        let n = p.NumberOfThreads as usize;
        let suspended = n > 0
            && pid > 4
            && (0..n).all(|i| {
                let t = unsafe { &*threads_ptr.add(i) };
                t.ThreadState == 5 && t.WaitReason == 5
            });
        out.push(Proc {
            suspended,
            io_bytes: (p.ReadTransferCount + p.WriteTransferCount).max(0) as u64,
            pid,
            parent_pid: p.InheritedFromUniqueProcessId as u32,
            name,
            threads: p.NumberOfThreads,
            handles: p.HandleCount,
            session: p.SessionId,
            private_ws: p.WorkingSetPrivateSize.max(0) as u64,
            working_set: p.WorkingSetSize as u64,
            commit: p.PrivatePageCount as u64,
            cpu_time: (p.UserTime + p.KernelTime).max(0) as u64,
            create_time: p.CreateTime,
        });
        if p.NextEntryOffset == 0 {
            break;
        }
        offset += p.NextEntryOffset as usize;
    }
    out
}

pub fn memory() -> MemInfo {
    let mut pi = PERFORMANCE_INFORMATION {
        cb: std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32,
        ..Default::default()
    };
    let mut installed_kb = 0u64;
    unsafe {
        K32GetPerformanceInfo(&mut pi, pi.cb);
        GetPhysicallyInstalledSystemMemory(&mut installed_kb);
    }
    let pg = pi.PageSize.max(1) as u64;
    let usable_total = pi.PhysicalTotal as u64 * pg;
    MemInfo {
        installed: (installed_kb * 1024).max(usable_total),
        usable_total,
        available: pi.PhysicalAvailable as u64 * pg,
        standby_cache: pi.SystemCache as u64 * pg,
        kernel_paged: pi.KernelPaged as u64 * pg,
        kernel_nonpaged: pi.KernelNonpaged as u64 * pg,
        commit_total: pi.CommitTotal as u64 * pg,
        commit_limit: pi.CommitLimit as u64 * pg,
        handles: pi.HandleCount,
        threads: pi.ThreadCount,
    }
}

/// Full path of the program file, when Windows lets us see it.
pub fn exe_path(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len);
        CloseHandle(h);
        if ok == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

pub fn kill(pid: u32) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return Err(explain(GetLastError()));
        }
        let ok = TerminateProcess(h, 1);
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(explain(err));
        }
    }
    Ok(())
}

fn explain(code: u32) -> String {
    match code {
        5 => "Access denied. Try \"Restart as admin\", or it's a protected Windows process.".into(),
        87 => "That process has already exited.".into(),
        c => format!("Windows error {c}"),
    }
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

/// When running as admin, turn on the privileges RamScope uses:
/// SeDebugPrivilege (see / end other users' processes) and
/// SeProfileSingleProcessPrivilege (clear the memory cache).
pub fn enable_debug_privilege() {
    for name in ["SeDebugPrivilege", "SeProfileSingleProcessPrivilege", "SeIncreaseQuotaPrivilege"] {
        enable_privilege(name);
    }
}

fn enable_privilege(name: &str) {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return;
        }
        let mut luid = LUID::default();
        let name = wide(name);
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Luid: luid, Attributes: SE_PRIVILEGE_ENABLED };
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        }
        CloseHandle(token);
    }
}

/// Relaunch this program elevated (shows the UAC prompt). Returns true if it started.
pub fn relaunch_as_admin() -> bool {
    unsafe {
        let mut buf = [0u16; 1024];
        let n = GetModuleFileNameW(std::ptr::null_mut(), buf.as_mut_ptr(), buf.len() as u32);
        if n == 0 {
            return false;
        }
        let mut exe: Vec<u16> = buf[..n as usize].to_vec();
        exe.push(0);
        let op = wide("runas");
        let args = wide("--relaunch");
        let r = ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            exe.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
        r as usize > 32
    }
}

/// Open Explorer with the file selected.
pub fn show_in_explorer(path: &str) {
    let _ = std::process::Command::new("explorer.exe")
        .arg(format!("/select,{path}"))
        .spawn();
}

/// Politely ask a program to close (same as clicking its X), so it can offer
/// to save your work. Returns true if it had a window to close.
pub fn close_windows(pid: u32) -> bool {
    struct Ctx {
        pid: u32,
        found: bool,
    }
    unsafe extern "system" fn cb(hwnd: HANDLE, l: isize) -> BOOL {
        let ctx = &mut *(l as *mut Ctx);
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner == ctx.pid && IsWindowVisible(hwnd) != 0 && GetWindow(hwnd, GW_OWNER).is_null() {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
            ctx.found = true;
        }
        1
    }
    let mut ctx = Ctx { pid, found: false };
    unsafe {
        EnumWindows(cb, &mut ctx as *mut Ctx as isize);
    }
    ctx.found
}

#[derive(Clone, Copy)]
pub enum Priority {
    Normal,
    High,
}

pub fn set_priority(pid: u32, p: Priority) -> Result<(), String> {
    let class = match p {
        Priority::Normal => 0x0000_0020,
        Priority::High => 0x0000_0080,
    };
    unsafe {
        let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if h.is_null() {
            return Err(explain(GetLastError()));
        }
        let ok = SetPriorityClass(h, class);
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(explain(err));
        }
    }
    Ok(())
}

fn command_hidden(prog: &str, args: &[&str]) -> std::process::Command {
    let mut c = std::process::Command::new(prog);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no flashing console
    }
    c
}

/// GUID of the power plan that's on right now.
pub fn active_power_scheme() -> Option<String> {
    let out = command_hidden("powercfg", &["/getactivescheme"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let start = text.find(": ")? + 2;
    let guid: String = text[start..].chars().take(36).collect();
    (guid.len() == 36 && guid.chars().filter(|c| *c == '-').count() == 4).then_some(guid)
}

/// Switch power plan. Accepts a GUID or an alias like SCHEME_MIN (High performance)
/// or SCHEME_BALANCED.
pub fn set_power_scheme(scheme: &str) -> bool {
    command_hidden("powercfg", &["/setactive", scheme])
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Shut down WSL and Docker's Linux VM (the "Vmmem" process). Runs in the background.
pub fn wsl_shutdown() {
    let _ = command_hidden("wsl", &["--shutdown"]).spawn();
}

// ------------------------------------------------------------ memory cache ---

#[derive(Clone, Copy)]
pub enum CacheCommand {
    /// Write "modified" pages (changed data waiting for disk) out to disk.
    FlushModified = 3,
    /// Drop the whole standby cache.
    PurgeStandby = 4,
    /// Drop only the lowest-priority standby cache (prefetched stuff).
    PurgeLowPriority = 5,
}

/// Same thing RAMMap's "Empty Standby List" does. Needs admin.
pub fn memory_command(cmd: CacheCommand) -> Result<(), String> {
    let mut c = cmd as u32;
    let st = unsafe { NtSetSystemInformation(80, &mut c as *mut u32 as *mut c_void, 4) };
    match st as u32 {
        0 => Ok(()),
        0xC000_0061 | 0xC000_0022 => Err("Needs admin. Click \"Restart as admin\" first.".into()),
        other => Err(format!("Windows refused (0x{other:08X}).")),
    }
}

/// Push a process's idle memory out of RAM (it reloads what it actually needs).
pub fn trim_process(pid: u32) -> Result<(), String> {
    unsafe {
        let h = OpenProcess(PROCESS_SET_QUOTA | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return Err(explain(GetLastError()));
        }
        let ok = K32EmptyWorkingSet(h);
        let err = GetLastError();
        CloseHandle(h);
        if ok == 0 {
            return Err(explain(err));
        }
    }
    Ok(())
}

// ------------------------------------------------------------------- time ---

fn fmt_systemtime(t: &SYSTEMTIME) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Local time right now, as "YYYY-MM-DD HH:MM:SS".
pub fn now_local() -> String {
    let mut t = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut t) };
    fmt_systemtime(&t)
}

/// "2026-12-10T02:01:02.1234567Z" (UTC) -> local "YYYY-MM-DD HH:MM:SS".
pub fn utc_iso_to_local(iso: &str) -> Option<String> {
    let num = |a: usize, b: usize| iso.get(a..b)?.parse::<u16>().ok();
    let utc = SYSTEMTIME {
        wYear: num(0, 4)?,
        wMonth: num(5, 7)?,
        wDayOfWeek: 0,
        wDay: num(8, 10)?,
        wHour: num(11, 13)?,
        wMinute: num(14, 16)?,
        wSecond: num(17, 19)?,
        wMilliseconds: 0,
    };
    let mut local = SYSTEMTIME::default();
    if unsafe { SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) } == 0 {
        return None;
    }
    Some(fmt_systemtime(&local))
}
