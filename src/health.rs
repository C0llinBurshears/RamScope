//! Health log: a running record of everything that tends to cause glitches.
//!
//! Sources (all low-overhead):
//! * The once-a-second hardware sampler (perf.rs) calls `Watcher::observe`,
//!   which looks for driver-latency spikes, freezes, maxed CPU / disk,
//!   paging, low memory, full VRAM, Wi-Fi / Ethernet drops and mice or
//!   keyboards disconnecting.
//! * Windows tells us when the screen turns off / on (no polling).
//! * Every 30 s we read new entries from Windows' own event logs (graphics
//!   driver crashes, hardware errors, app crashes, sleep / wake ...). On start
//!   we also load the last 3 days.
//! * Ctrl+Alt+G (works even when the screen is scrambled) marks "a glitch
//!   happened now" and saves a snapshot of what the PC was doing.
//!
//! Live events are also appended to %LOCALAPPDATA%\RamScope\health-log.txt.

#![allow(non_snake_case)]

use crate::fmt_bytes;
use crate::perf::{NetKind, Snapshot};
use crate::sys;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ----------------------------------------------------------------- types ---

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Cat {
    Mark,
    Display,
    Input,
    Stutter,
    Memory,
    Network,
    Power,
    Hardware,
    Disk,
    Crash,
    Other,
}

impl Cat {
    pub const ALL: [Cat; 11] = [
        Cat::Mark, Cat::Display, Cat::Input, Cat::Stutter, Cat::Memory, Cat::Network,
        Cat::Power, Cat::Hardware, Cat::Disk, Cat::Crash, Cat::Other,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Cat::Mark => "Your marks",
            Cat::Display => "Display & GPU",
            Cat::Input => "Mouse & USB",
            Cat::Stutter => "Stutters & freezes",
            Cat::Memory => "Memory",
            Cat::Network => "Network",
            Cat::Power => "Sleep & screen",
            Cat::Hardware => "Hardware errors",
            Cat::Disk => "Disk",
            Cat::Crash => "App crashes",
            Cat::Other => "Other Windows errors",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Sev {
    Info,
    Warn,
    Bad,
}

impl Sev {
    fn word(self) -> &'static str {
        match self {
            Sev::Info => "info",
            Sev::Warn => "warning",
            Sev::Bad => "problem",
        }
    }
}

#[derive(Clone)]
pub struct Event {
    /// Local time "YYYY-MM-DD HH:MM:SS" (sorts correctly as text).
    pub time: String,
    pub cat: Cat,
    pub sev: Sev,
    pub title: String,
    pub detail: String,
    pub from_windows: bool,
}

struct Store {
    events: Vec<Event>,
    started: String,
    hotkey_ok: Option<bool>,
    file: Option<std::fs::File>,
    path: Option<PathBuf>,
}

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();
static LAST_SUMMARY: Mutex<String> = Mutex::new(String::new());
/// "Auto-clear cache" toggle (the cache window sets it; the watcher acts on it).
pub static AUTO_CLEAR: AtomicBool = AtomicBool::new(false);
static DISPLAY_FIRST: AtomicBool = AtomicBool::new(true);
const MAX_EVENTS: usize = 5000;

fn store() -> &'static Mutex<Store> {
    STORE.get_or_init(|| {
        let path = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("RamScope").join("health-log.txt"));
        let file = path.as_ref().and_then(|p| {
            std::fs::create_dir_all(p.parent()?).ok()?;
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).ok()?;
            if f.metadata().map(|m| m.len() == 0).unwrap_or(false) {
                let _ = writeln!(f, "time\tseverity\tcategory\twhat happened\tdetails");
            }
            Some(f)
        });
        Mutex::new(Store { events: Vec::new(), started: sys::now_local(), hotkey_ok: None, file, path })
    })
}

fn push(ev: Event, write_file: bool) {
    let Ok(mut s) = store().lock() else { return };
    if write_file {
        if let Some(f) = s.file.as_mut() {
            let _ = writeln!(
                f,
                "{}\t{}\t{}\t{}\t{}",
                ev.time,
                ev.sev.word(),
                ev.cat.label(),
                ev.title,
                ev.detail.replace(['\n', '\r', '\t'], " ")
            );
        }
    }
    let i = s.events.partition_point(|e| e.time <= ev.time);
    s.events.insert(i, ev);
    if s.events.len() > MAX_EVENTS {
        s.events.remove(0);
    }
}

/// Record something RamScope noticed just now.
pub fn log(cat: Cat, sev: Sev, title: impl Into<String>, detail: impl Into<String>) {
    push(
        Event { time: sys::now_local(), cat, sev, title: title.into(), detail: detail.into(), from_windows: false },
        true,
    );
}

pub fn events() -> Vec<Event> {
    store().lock().map(|s| s.events.clone()).unwrap_or_default()
}

pub struct Status {
    pub started: String,
    pub hotkey_ok: Option<bool>,
    pub path: Option<PathBuf>,
}

pub fn status() -> Status {
    store()
        .lock()
        .map(|s| Status { started: s.started.clone(), hotkey_ok: s.hotkey_ok, path: s.path.clone() })
        .unwrap_or(Status { started: String::new(), hotkey_ok: None, path: None })
}

/// Start the background listeners. Call once at startup.
pub fn start() {
    let _ = store();
    log(Cat::Power, Sev::Info, "RamScope started monitoring", "");
    std::thread::spawn(eventlog_loop);
    std::thread::spawn(hotkey_loop);
    register_display_notifications();
}

/// "A glitch just happened": saves what the PC was doing right now.
pub fn mark_glitch(how: &'static str) {
    std::thread::spawn(move || {
        let summary = LAST_SUMMARY.lock().map(|s| s.clone()).unwrap_or_default();
        let top = top_cpu(300);
        log(
            Cat::Mark,
            Sev::Bad,
            format!("You marked a glitch ({how})"),
            format!("At that moment: {summary}\nBusiest programs: {top}"),
        );
    });
}

/// Busiest processes over the next `ms` milliseconds, e.g. "chrome.exe 31%, ...".
fn top_cpu(ms: u64) -> String {
    let ncpu = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64;
    let a: HashMap<(u32, i64), u64> = sys::processes().into_iter().map(|p| ((p.pid, p.create_time), p.cpu_time)).collect();
    std::thread::sleep(Duration::from_millis(ms));
    let mut v: Vec<(String, f64)> = sys::processes()
        .into_iter()
        .filter(|p| p.pid != 0)
        .filter_map(|p| {
            let before = a.get(&(p.pid, p.create_time))?;
            let pct = p.cpu_time.saturating_sub(*before) as f64 / (ms as f64 * 10_000.0 * ncpu) * 100.0;
            Some((p.name, pct))
        })
        .collect();
    v.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
    let parts: Vec<String> = v.into_iter().take(3).filter(|(_, p)| *p >= 1.0).map(|(n, p)| format!("{n} {p:.0}%")).collect();
    if parts.is_empty() { "nothing busy".into() } else { parts.join(", ") }
}

// --------------------------------------------------------------- raw FFI ---

#[repr(C)]
struct Guid {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

#[repr(C)]
struct SubscribeParams {
    cb: unsafe extern "system" fn(*mut c_void, u32, *mut c_void) -> u32,
    ctx: *mut c_void,
}

#[repr(C)]
struct Msg {
    hwnd: *mut c_void,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    pt_x: i32,
    pt_y: i32,
    private: u32,
}

#[repr(C)]
struct RawDev {
    h: *mut c_void,
    kind: u32,
}

#[cfg_attr(windows, link(name = "user32"))]
extern "system" {
    fn RegisterHotKey(hwnd: *mut c_void, id: i32, mods: u32, vk: u32) -> i32;
    fn GetMessageW(msg: *mut Msg, hwnd: *mut c_void, min: u32, max: u32) -> i32;
    fn GetRawInputDeviceList(list: *mut RawDev, num: *mut u32, size: u32) -> u32;
    fn GetRawInputDeviceInfoW(dev: *mut c_void, cmd: u32, data: *mut c_void, size: *mut u32) -> u32;
}

#[cfg_attr(windows, link(name = "powrprof"))]
extern "system" {
    fn PowerSettingRegisterNotification(guid: *const Guid, flags: u32, recipient: *mut c_void, handle: *mut *mut c_void) -> u32;
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    fn GetTickCount64() -> u64;
    fn QueryUnbiasedInterruptTime(t: *mut u64) -> i32;
}

// ------------------------------------------------------- Ctrl+Alt+G hotkey ---

fn hotkey_loop() {
    const MOD_ALT: u32 = 0x1;
    const MOD_CONTROL: u32 = 0x2;
    const MOD_NOREPEAT: u32 = 0x4000;
    const WM_HOTKEY: u32 = 0x0312;
    let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), 1, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x47) } != 0;
    if let Ok(mut s) = store().lock() {
        s.hotkey_ok = Some(ok);
    }
    if !ok {
        return;
    }
    let mut msg: Msg = unsafe { std::mem::zeroed() };
    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
        if msg.message == WM_HOTKEY {
            mark_glitch("Ctrl+Alt+G");
        }
    }
}

// ------------------------------------------------------ screen on / off ---

static DISPLAY_GUID: Guid = Guid {
    d1: 0x6FE69556,
    d2: 0x704A,
    d3: 0x47A0,
    d4: [0x8F, 0x24, 0xC2, 0x8D, 0x93, 0x6F, 0xDA, 0x47],
};

unsafe extern "system" fn display_cb(_ctx: *mut c_void, kind: u32, setting: *mut c_void) -> u32 {
    const PBT_POWERSETTINGCHANGE: u32 = 0x8013;
    if kind != PBT_POWERSETTINGCHANGE || setting.is_null() {
        return 0;
    }
    let state = std::ptr::read_unaligned((setting as *const u8).add(20) as *const u32);
    if DISPLAY_FIRST.swap(false, Ordering::SeqCst) {
        return 0; // Windows sends the current state right after we register.
    }
    match state {
        0 => log(Cat::Power, Sev::Info, "Screen turned off", "Windows turned the display off (idle timeout or sleep)."),
        1 => log(Cat::Power, Sev::Info, "Screen turned on", "If the screen looks scrambled now, press Ctrl+Alt+G so it gets linked to this wake-up."),
        2 => log(Cat::Power, Sev::Info, "Screen dimmed", ""),
        _ => {}
    }
    0
}

fn register_display_notifications() {
    const DEVICE_NOTIFY_CALLBACK: u32 = 2;
    let params = Box::leak(Box::new(SubscribeParams { cb: display_cb, ctx: std::ptr::null_mut() }));
    let mut handle: *mut c_void = std::ptr::null_mut();
    unsafe {
        PowerSettingRegisterNotification(
            &DISPLAY_GUID,
            DEVICE_NOTIFY_CALLBACK,
            params as *mut SubscribeParams as *mut c_void,
            &mut handle,
        );
    }
}

// --------------------------------------------------------- mice & keyboards ---

fn vendor(vid: &str) -> &'static str {
    match vid {
        "046D" => "Logitech",
        "1532" => "Razer",
        "1038" => "SteelSeries",
        "045E" => "Microsoft",
        "1B1C" => "Corsair",
        "258A" => "Glorious / Sinowealth",
        "3367" => "Endgame Gear",
        "0951" | "03F0" => "HyperX / HP",
        "093A" => "PixArt",
        "04D9" => "Holtek",
        "1EA7" => "SHARKOON",
        "320F" => "Glorious",
        "373B" => "Compx (Lamzu / Pulsar)",
        "3554" => "Pulsar",
        "05AC" => "Apple",
        "0B05" => "ASUS",
        "17EF" => "Lenovo",
        "413C" => "Dell",
        _ => "",
    }
}

/// (kind, label) -> number of HID entries. A mouse often shows up several times.
fn input_devices() -> HashMap<(&'static str, String), u32> {
    let mut out = HashMap::new();
    let size = std::mem::size_of::<RawDev>() as u32;
    let mut n = 0u32;
    unsafe {
        if GetRawInputDeviceList(std::ptr::null_mut(), &mut n, size) == u32::MAX || n == 0 {
            return out;
        }
    }
    let mut list: Vec<RawDev> = (0..n).map(|_| RawDev { h: std::ptr::null_mut(), kind: 0 }).collect();
    let got = unsafe { GetRawInputDeviceList(list.as_mut_ptr(), &mut n, size) };
    if got == u32::MAX {
        return out;
    }
    for d in list.iter().take(got as usize) {
        let kind = match d.kind {
            0 => "Mouse",
            1 => "Keyboard",
            _ => continue,
        };
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        const RIDI_DEVICENAME: u32 = 0x2000_0007;
        let r = unsafe { GetRawInputDeviceInfoW(d.h, RIDI_DEVICENAME, buf.as_mut_ptr() as *mut c_void, &mut len) };
        if r == u32::MAX || r == 0 {
            continue;
        }
        let name = String::from_utf16_lossy(&buf[..(r as usize).min(buf.len())]).trim_end_matches('\0').to_uppercase();
        if name.contains("RDP_") || name.contains("ROOT#") {
            continue;
        }
        let grab = |key: &str| name.find(key).and_then(|i| name.get(i + 4..i + 8)).map(|s| s.to_string());
        let label = match (grab("VID_"), grab("PID_")) {
            (Some(v), Some(p)) => {
                let brand = vendor(&v);
                if brand.is_empty() { format!("USB device {v}:{p}") } else { format!("{brand} ({v}:{p})") }
            }
            _ => "Built-in".to_string(),
        };
        *out.entry((kind, label)).or_insert(0) += 1;
    }
    out
}

// ---------------------------------------------------------- live watcher ---

fn fmt_dur(ms: u64) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}h {}m", s / 3600, (s / 60) % 60)
    } else if s >= 60 {
        format!("{}m {}s", s / 60, s % 60)
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

fn unbiased_ms() -> u64 {
    let mut t = 0u64;
    unsafe { QueryUnbiasedInterruptTime(&mut t) };
    t / 10_000
}

pub struct Watcher {
    sustain: HashMap<String, u32>,
    cooldown: HashMap<String, Instant>,
    last_tick: u64,
    last_unbiased: u64,
    wifi_state: Option<String>,
    wifi_ssid: String,
    eth_up: HashMap<String, bool>,
    devices: Option<HashMap<(&'static str, String), u32>>,
    tick: u64,
    last_auto_clear: Option<Instant>,
}

impl Watcher {
    pub fn new() -> Self {
        Watcher {
            sustain: HashMap::new(),
            cooldown: HashMap::new(),
            last_tick: unsafe { GetTickCount64() },
            last_unbiased: unbiased_ms(),
            wifi_state: None,
            wifi_ssid: String::new(),
            eth_up: HashMap::new(),
            devices: None,
            tick: 0,
            last_auto_clear: None,
        }
    }

    /// True exactly once when `cond` has held for `secs` checks in a row.
    fn held(&mut self, key: &str, cond: bool, secs: u32) -> bool {
        let c = self.sustain.entry(key.to_string()).or_insert(0);
        if cond { *c += 1 } else { *c = 0 }
        *c == secs
    }

    fn ready(&mut self, key: &str, cool: Duration) -> bool {
        let now = Instant::now();
        match self.cooldown.get(key) {
            Some(t) if now.duration_since(*t) < cool => false,
            _ => {
                self.cooldown.insert(key.to_string(), now);
                true
            }
        }
    }

    pub fn observe(&mut self, s: &Snapshot) {
        self.tick += 1;
        let minute = Duration::from_secs(60);

        // ---- Freezes and sleep: was our once-a-second check late?
        let tick = unsafe { GetTickCount64() };
        let unb = unbiased_ms();
        let dt = tick.saturating_sub(self.last_tick);
        let awake = unb.saturating_sub(self.last_unbiased);
        let asleep = dt.saturating_sub(awake);
        self.last_tick = tick;
        self.last_unbiased = unb;
        if asleep > 5_000 {
            log(Cat::Power, Sev::Info, format!("PC was asleep for {}", fmt_dur(asleep)), "");
        } else if dt > 4_000 {
            log(
                Cat::Stutter,
                Sev::Bad,
                format!("Whole PC froze for about {}", fmt_dur(dt.saturating_sub(1_000))),
                "RamScope's once-a-second check ran late, so Windows was stuck. The mouse and screen were most likely frozen too.",
            );
        }

        // ---- Driver latency (the classic mouse-skip / audio-crackle cause)
        let lat = s.dpc >= 4.0 || s.interrupt >= 4.0;
        if self.held("dpc", lat, 2) && self.ready("dpc", minute) {
            log(
                Cat::Stutter,
                Sev::Warn,
                format!("Driver latency spike: DPC {:.1}%, interrupt {:.1}%", s.dpc, s.interrupt),
                "Drivers tied up the CPU at the hardware level (normal is under 1%). This makes the mouse skip and audio crackle. Usual suspects: Wi-Fi, audio, GPU or USB drivers.",
            );
        }

        // ---- CPU maxed
        if self.held("cpu", s.cpu.util >= 95.0, 3) && self.ready("cpu", minute) {
            log(Cat::Stutter, Sev::Warn, format!("CPU maxed out ({:.0}%)", s.cpu.util), format!("Busiest: {}", top_cpu(250)));
        }

        // ---- Disks maxed
        for d in &s.disks {
            let key = format!("disk:{}", d.id);
            if self.held(&key, d.active >= 95.0, 5) && self.ready(&key, minute) {
                log(
                    Cat::Disk,
                    Sev::Warn,
                    format!("{} at 100% for 5+ seconds", d.title),
                    format!(
                        "Reading {}/s, writing {}/s. A maxed-out drive makes everything hitch.",
                        fmt_bytes(d.read as u64),
                        fmt_bytes(d.write as u64)
                    ),
                );
            }
        }

        // ---- Memory pressure
        if self.held("paging", s.hard_faults >= 1500.0, 3) && self.ready("paging", minute) {
            log(
                Cat::Memory,
                Sev::Warn,
                format!("Heavy paging ({:.0} pages/s read from disk)", s.hard_faults),
                "Windows is pulling memory back from the disk because RAM ran short. This causes stutters.",
            );
        }
        let m = &s.mem;
        let low = m.usable_total > 0 && (m.available as f64) < m.usable_total as f64 * 0.06;
        if self.held("lowmem", low, 3) && self.ready("lowmem", minute) {
            log(Cat::Memory, Sev::Bad, format!("Almost out of RAM ({} left)", fmt_bytes(m.available)), "");
        }
        let commit_full = m.commit_limit > 0 && (m.commit_total as f64) > m.commit_limit as f64 * 0.95;
        if self.held("commit", commit_full, 3) && self.ready("commit", minute) {
            log(
                Cat::Memory,
                Sev::Bad,
                "Memory commit limit almost reached",
                format!(
                    "{} of {} promised to programs. Apps may crash. A bigger page file or closing programs fixes it.",
                    fmt_bytes(m.commit_total),
                    fmt_bytes(m.commit_limit)
                ),
            );
        }

        // ---- GPU memory full
        for g in &s.gpus {
            let key = format!("vram:{}", g.id);
            let full = g.ded_total > 0 && (g.ded_used as f64) > g.ded_total as f64 * 0.95;
            if self.held(&key, full, 5) && self.ready(&key, Duration::from_secs(300)) {
                log(
                    Cat::Display,
                    Sev::Warn,
                    format!("Video memory full on {}", g.name),
                    "Apps spill into slower shared memory, which causes stutters and texture glitches.",
                );
            }
        }

        // ---- Network
        for n in &s.nets {
            match n.kind {
                NetKind::Ethernet => {
                    let up = n.link_bps > 0.0;
                    match self.eth_up.insert(n.id.clone(), up) {
                        Some(true) if !up => log(Cat::Network, Sev::Warn, "Ethernet link lost", n.name.clone()),
                        Some(false) if up => log(Cat::Network, Sev::Info, "Ethernet connected", n.name.clone()),
                        _ => {}
                    }
                }
                NetKind::WiFi => {
                    let Some(w) = &n.wifi else { continue };
                    let state = w.state.to_lowercase();
                    let connected = state == "connected";
                    if let Some(prev) = &self.wifi_state {
                        let was = prev == "connected";
                        if was && !connected {
                            log(Cat::Network, Sev::Warn, format!("Wi-Fi disconnected (was on {})", self.wifi_ssid), w.state.clone());
                        } else if !was && connected {
                            log(Cat::Network, Sev::Info, format!("Wi-Fi connected to {}", w.ssid), "");
                        }
                    }
                    self.wifi_state = Some(state);
                    if connected {
                        self.wifi_ssid = w.ssid.clone();
                        let sig: u32 = w.signal.trim_end_matches('%').trim().parse().unwrap_or(100);
                        if sig < 35 && self.ready("wifi_weak", Duration::from_secs(600)) {
                            log(Cat::Network, Sev::Warn, format!("Weak Wi-Fi signal ({sig}%)"), format!("On {}", w.ssid));
                        }
                    }
                }
                _ => {}
            }
        }

        // ---- Mice & keyboards connecting / dropping out
        if self.tick % 2 == 0 {
            let now = input_devices();
            if let Some(prev) = &self.devices {
                for ((kind, label), _) in prev.iter().filter(|(k, _)| !now.contains_key(*k)) {
                    log(
                        Cat::Input,
                        Sev::Bad,
                        format!("{kind} disconnected: {label}"),
                        "The USB link dropped. If you didn't unplug it, try another USB port (directly on the motherboard), a different cable or a closer wireless receiver.",
                    );
                }
                for ((kind, label), _) in now.iter().filter(|(k, _)| !prev.contains_key(*k)) {
                    log(Cat::Input, Sev::Info, format!("{kind} connected: {label}"), "");
                }
            }
            self.devices = Some(now);
        }

        // ---- Auto-clear the standby cache (for games that stutter when RAM is tight)
        if AUTO_CLEAR.load(Ordering::Relaxed) {
            let tight = s.cache.free_zero < (1u64 << 30) && s.cache.standby() > (1u64 << 30);
            let recent = self.last_auto_clear.map(|t| t.elapsed() < Duration::from_secs(30)).unwrap_or(false);
            if tight && !recent {
                self.last_auto_clear = Some(Instant::now());
                match sys::memory_command(sys::CacheCommand::PurgeStandby) {
                    Ok(()) => log(
                        Cat::Memory,
                        Sev::Info,
                        format!("Auto-cleared {} of cached memory", fmt_bytes(s.cache.standby())),
                        "Free RAM had dropped under 1 GB.",
                    ),
                    Err(e) => {
                        AUTO_CLEAR.store(false, Ordering::Relaxed);
                        log(Cat::Memory, Sev::Warn, "Auto-clear cache turned off", e);
                    }
                }
            }
        }

        // ---- Snapshot text for Ctrl+Alt+G marks
        let gpu = s.gpus.iter().map(|g| g.util).fold(0.0, f32::max);
        let disk = s.disks.iter().map(|d| d.active).fold(0.0, f32::max);
        let used = m.usable_total.saturating_sub(m.available);
        if let Ok(mut sum) = LAST_SUMMARY.lock() {
            *sum = format!(
                "CPU {:.0}%, driver latency (DPC {:.1}% / interrupt {:.1}%), GPU {:.0}%, disk {:.0}% busy, RAM {} of {}, paging {:.0}/s",
                s.cpu.util, s.dpc, s.interrupt, gpu, disk, fmt_bytes(used), fmt_bytes(m.usable_total), s.hard_faults
            );
        }
    }
}

// ------------------------------------------------------ Windows event logs ---

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#xD;", "")
        .replace("&#xA;", "\n")
        .replace("&amp;", "&")
}

fn attr<'a>(s: &'a str, key: &str) -> Option<&'a str> {
    let i = s.find(key)? + key.len();
    let rest = &s[i..];
    let q = rest.chars().next()?;
    let rest = &rest[q.len_utf8()..];
    rest.find(q).map(|j| &rest[..j])
}

fn tag<'a>(s: &'a str, name: &str) -> Option<&'a str> {
    let i = s.find(&format!("<{name}"))?;
    let after = &s[i + name.len() + 1..];
    if after.starts_with("/>") {
        return None;
    }
    let gt = after.find('>')?;
    let body = &after[gt + 1..];
    let end = body.find(&format!("</{name}>"))?;
    Some(&body[..end])
}

fn first_line(msg: &str) -> String {
    msg.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("").chars().take(140).collect()
}

/// Decide whether a Windows event is worth showing, and how to describe it.
fn classify(provider: &str, id: u32, level: u32, msg: &str) -> Option<(Cat, Sev, String)> {
    let p = provider.to_lowercase();
    let sev = if level <= 2 { Sev::Bad } else { Sev::Warn };
    const GPU: &[&str] = &[
        "nvlddmkm", "amdkmdag", "amdwddmg", "amdkmpfd", "igfx", "igfxn", "igfxnd", "igdkmd64", "igdkmdn64", "igdkmdnd64",
    ];

    if p == "display" && id == 4101 {
        return Some((Cat::Display, Sev::Bad, "Graphics driver crashed and recovered (TDR)".into()));
    }
    if GPU.contains(&p.as_str()) || p.contains("dxgkrnl") {
        return Some((Cat::Display, sev, format!("Graphics driver error ({provider} #{id})")));
    }
    if p == "windows error reporting" && id == 1001 {
        if msg.contains("LiveKernelEvent") {
            let code = msg.split("P1:").nth(1).map(|r| r.split_whitespace().next().unwrap_or("").to_string()).unwrap_or_default();
            let what = match code.as_str() {
                "141" | "117" | "1a8" | "1A8" => "GPU stopped responding",
                _ => "Windows hardware/driver hiccup",
            };
            return Some((Cat::Display, Sev::Bad, format!("{what} (LiveKernelEvent {code})")));
        }
        if msg.contains("BlueScreen") {
            return Some((Cat::Crash, Sev::Bad, "Blue screen crash".into()));
        }
        return None;
    }
    if p.contains("whea-logger") {
        let what = match id {
            17 => "Corrected PCIe hardware error",
            18 | 19 => "Fatal / CPU hardware error",
            47 => "Corrected memory error",
            _ => "Hardware error",
        };
        return Some((Cat::Hardware, if id == 17 || id == 47 { Sev::Warn } else { Sev::Bad }, format!("{what} (WHEA #{id})")));
    }
    if p == "microsoft-windows-kernel-power" {
        return match id {
            41 => Some((Cat::Power, Sev::Bad, "PC restarted without shutting down properly".into())),
            42 => Some((Cat::Power, Sev::Info, "PC went to sleep".into())),
            _ => None,
        };
    }
    if p == "microsoft-windows-power-troubleshooter" && id == 1 {
        let src = msg.split("Wake Source:").nth(1).map(|r| r.trim().lines().next().unwrap_or("").to_string()).unwrap_or_default();
        return Some((Cat::Power, Sev::Info, if src.is_empty() { "PC woke from sleep".into() } else { format!("PC woke from sleep ({src})") }));
    }
    if p.contains("kernel-pnp") || p.contains("usbhub") || p.contains("usb-usbhub") || p == "usb" || p.contains("hidusb") || p.contains("mouhid") {
        return Some((Cat::Input, sev, format!("Device / USB problem: {}", first_line(msg))));
    }
    if ["disk", "ntfs", "stornvme", "storahci", "iastorac", "iastora", "volmgr", "microsoft-windows-ntfs", "microsoft-windows-storport"]
        .iter()
        .any(|d| p == *d)
    {
        return Some((Cat::Disk, sev, format!("Disk error: {}", first_line(msg))));
    }
    if ["netwtw", "netwlv", "e1d", "e1i", "e2f", "rt640", "rtwlan", "rtux", "athw", "qcamain", "mtkwl", "microsoft-windows-wlan", "microsoft-windows-ndis"]
        .iter()
        .any(|n| p.starts_with(n))
    {
        return Some((Cat::Network, sev, format!("Network adapter: {}", first_line(msg))));
    }
    if p == "application error" && id == 1000 {
        let app = msg.split("Faulting application name:").nth(1).and_then(|r| r.split(',').next()).unwrap_or("?").trim().to_string();
        return Some((Cat::Crash, Sev::Bad, format!("App crashed: {app}")));
    }
    if p == "application hang" && id == 1002 {
        let app = msg.split_whitespace().nth(1).unwrap_or("?").to_string();
        return Some((Cat::Crash, Sev::Warn, format!("App froze: {app}")));
    }
    if p.contains("distributedcom") || p.contains("dcom") || level >= 3 {
        return None; // too noisy to be useful
    }
    Some((Cat::Other, sev, format!("{provider}: {}", first_line(msg))))
}

fn query_log(channel: &str, cond: &str, window_ms: u64) -> String {
    let q = format!("*[System[({cond}) and TimeCreated[timediff(@SystemTime) <= {window_ms}]]]");
    let mut c = std::process::Command::new("wevtutil");
    c.args(["qe", channel, &format!("/q:{q}"), "/f:RenderedXml", "/rd:true", "/c:500"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c.output().map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

fn eventlog_loop() {
    let mut seen: HashSet<(String, u64)> = HashSet::new();
    let mut first = true;
    let sources = [
        (
            "System",
            "Level=1 or Level=2 or Level=3 or (EventID=42 and Provider[@Name='Microsoft-Windows-Kernel-Power']) or (EventID=1 and Provider[@Name='Microsoft-Windows-Power-Troubleshooter'])",
        ),
        ("Application", "Level=1 or Level=2 or (EventID=1001 and Provider[@Name='Windows Error Reporting'])"),
    ];
    loop {
        let window_ms: u64 = if first { 3 * 24 * 3600 * 1000 } else { 5 * 60 * 1000 };
        for (channel, cond) in sources {
            let xml = query_log(channel, cond, window_ms);
            for ev in xml.split("<Event xmlns").skip(1) {
                let Some(record) = tag(ev, "EventRecordID").and_then(|r| r.trim().parse::<u64>().ok()) else { continue };
                if !seen.insert((channel.to_string(), record)) {
                    continue;
                }
                let provider = attr(ev, "Provider Name=").unwrap_or("?");
                let id: u32 = tag(ev, "EventID").and_then(|v| v.trim().parse().ok()).unwrap_or(0);
                let level: u32 = tag(ev, "Level").and_then(|v| v.trim().parse().ok()).unwrap_or(4);
                let msg = tag(ev, "Message").map(unescape).unwrap_or_default();
                let Some((cat, sev, title)) = classify(provider, id, level, &msg) else { continue };
                let time = attr(ev, "SystemTime=").and_then(sys::utc_iso_to_local).unwrap_or_else(sys::now_local);
                let detail: String = format!("From Windows log: {provider}, event {id}\n{}", msg.trim()).chars().take(800).collect();
                push(Event { time, cat, sev, title, detail, from_windows: true }, !first);
            }
        }
        first = false;
        std::thread::sleep(Duration::from_secs(30));
    }
}
