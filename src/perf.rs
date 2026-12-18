//! Hardware monitoring: CPU, memory, disks, network adapters (Wi-Fi / Ethernet)
//! and GPUs. Runs on its own background thread once a second, so the window never
//! stutters while Windows gathers the numbers.
//!
//! Most numbers come from Windows performance counters (PDH), the same source
//! Task Manager's Performance tab uses. GPU names come from DXGI (DirectX).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use crate::sys::{self, MemInfo};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const HISTORY: usize = 60;

// ---------------------------------------------------------------- raw FFI ---

type HANDLE = *mut c_void;
type BOOL = i32;

#[repr(C)]
struct PdhItem {
    name: *const u16,
    status: u32,
    value: f64,
}

#[repr(C)]
struct GUID {
    d1: u32,
    d2: u16,
    d3: u16,
    d4: [u8; 8],
}

#[repr(C)]
struct DXGI_ADAPTER_DESC1 {
    Description: [u16; 128],
    VendorId: u32,
    DeviceId: u32,
    SubSysId: u32,
    Revision: u32,
    DedicatedVideoMemory: usize,
    DedicatedSystemMemory: usize,
    SharedSystemMemory: usize,
    LuidLow: u32,
    LuidHigh: i32,
    Flags: u32,
}

#[repr(C)]
struct SYSTEM_LOGICAL_PROCESSOR_INFORMATION {
    ProcessorMask: usize,
    Relationship: u32,
    Data: [u64; 2],
}

const _: () = assert!(std::mem::size_of::<PdhItem>() == 24);
const _: () = assert!(std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>() == 32);

const PDH_FMT_DOUBLE: u32 = 0x0000_0200;
const PDH_FMT_NOCAP100: u32 = 0x0000_8000;
const PDH_MORE_DATA: u32 = 0x8000_07D2;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

#[cfg_attr(windows, link(name = "pdh"))]
extern "system" {
    fn PdhOpenQueryW(src: *const u16, user: usize, q: *mut HANDLE) -> u32;
    fn PdhAddEnglishCounterW(q: HANDLE, path: *const u16, user: usize, c: *mut HANDLE) -> u32;
    fn PdhCollectQueryData(q: HANDLE) -> u32;
    fn PdhGetFormattedCounterArrayW(c: HANDLE, fmt: u32, size: *mut u32, count: *mut u32, items: *mut PdhItem) -> u32;
}

#[cfg_attr(windows, link(name = "dxgi"))]
extern "system" {
    fn CreateDXGIFactory1(riid: *const GUID, factory: *mut *mut c_void) -> i32;
}

#[cfg_attr(windows, link(name = "advapi32"))]
extern "system" {
    fn RegGetValueW(
        hkey: HANDLE,
        subkey: *const u16,
        value: *const u16,
        flags: u32,
        kind: *mut u32,
        data: *mut c_void,
        cb: *mut u32,
    ) -> i32;
}

#[cfg_attr(windows, link(name = "kernel32"))]
extern "system" {
    fn GetTickCount64() -> u64;
    fn GetDiskFreeSpaceExW(root: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> BOOL;
    fn GetLogicalProcessorInformation(buf: *mut SYSTEM_LOGICAL_PROCESSOR_INFORMATION, len: *mut u32) -> BOOL;
}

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

// ---------------------------------------------------------------- PDH ------

struct Query(HANDLE);
struct Counter(HANDLE);

impl Query {
    fn open() -> Option<Query> {
        let mut q: HANDLE = std::ptr::null_mut();
        (unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut q) } == 0).then_some(Query(q))
    }
    fn add(&self, path: &str) -> Option<Counter> {
        let w = wide(path);
        let mut c: HANDLE = std::ptr::null_mut();
        (unsafe { PdhAddEnglishCounterW(self.0, w.as_ptr(), 0, &mut c) } == 0).then_some(Counter(c))
    }
    fn collect(&self) {
        unsafe {
            PdhCollectQueryData(self.0);
        }
    }
}

impl Counter {
    /// (instance name, value) for every instance of this counter.
    fn read(&self) -> Vec<(String, f64)> {
        let fmt = PDH_FMT_DOUBLE | PDH_FMT_NOCAP100;
        let mut size = 0u32;
        let mut count = 0u32;
        let r = unsafe { PdhGetFormattedCounterArrayW(self.0, fmt, &mut size, &mut count, std::ptr::null_mut()) };
        if r != PDH_MORE_DATA || size == 0 {
            return Vec::new();
        }
        let mut buf: Vec<u64> = vec![0; size as usize / 8 + 2];
        let items = buf.as_mut_ptr() as *mut PdhItem;
        if unsafe { PdhGetFormattedCounterArrayW(self.0, fmt, &mut size, &mut count, items) } != 0 {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let it = unsafe { &*items.add(i) };
            if it.status <= 1 && it.value.is_finite() {
                out.push((from_wide_ptr(it.name), it.value));
            }
        }
        out
    }
    fn total(&self) -> Option<f64> {
        self.read().into_iter().next().map(|(_, v)| v)
    }
}

// ---------------------------------------------------- one-time hardware info ---

fn hklm() -> HANDLE {
    (0x8000_0002u32 as i32 as isize) as HANDLE
}

fn reg_string(subkey: &str, value: &str) -> Option<String> {
    let (k, v) = (wide(subkey), wide(value));
    let mut buf = [0u16; 512];
    let mut cb = (buf.len() * 2) as u32;
    let r = unsafe {
        RegGetValueW(hklm(), k.as_ptr(), v.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), buf.as_mut_ptr() as *mut c_void, &mut cb)
    };
    (r == 0).then(|| from_wide_buf(&buf).trim().to_string())
}

fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    let (k, v) = (wide(subkey), wide(value));
    let mut d = 0u32;
    let mut cb = 4u32;
    let r = unsafe {
        RegGetValueW(hklm(), k.as_ptr(), v.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut d as *mut u32 as *mut c_void, &mut cb)
    };
    (r == 0).then_some(d)
}

fn physical_cores() -> u32 {
    let mut len = 0u32;
    unsafe {
        GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len);
    }
    let n = len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
    if n == 0 {
        return 0;
    }
    let mut v: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = Vec::with_capacity(n);
    unsafe {
        if GetLogicalProcessorInformation(v.as_mut_ptr(), &mut len) == 0 {
            return 0;
        }
        v.set_len(n);
    }
    v.iter().filter(|i| i.Relationship == 0).count() as u32
}

struct Adapter {
    name: String,
    luid: String,
    dedicated: u64,
    shared: u64,
}

fn gpu_adapters() -> Vec<Adapter> {
    // IID_IDXGIFactory1 {770aae78-f26f-4dba-a829-253c83d1b387}
    let iid = GUID { d1: 0x770aae78, d2: 0xf26f, d3: 0x4dba, d4: [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87] };
    let mut out = Vec::new();
    unsafe {
        let mut factory: *mut c_void = std::ptr::null_mut();
        if CreateDXGIFactory1(&iid, &mut factory) < 0 || factory.is_null() {
            return out;
        }
        type EnumAdapters1 = unsafe extern "system" fn(*mut c_void, u32, *mut *mut c_void) -> i32;
        type GetDesc1 = unsafe extern "system" fn(*mut c_void, *mut DXGI_ADAPTER_DESC1) -> i32;
        type Release = unsafe extern "system" fn(*mut c_void) -> u32;
        let vfn = |obj: *mut c_void, i: usize| -> usize { *(*(obj as *const *const usize)).add(i) };

        let enum_adapters: EnumAdapters1 = std::mem::transmute(vfn(factory, 12));
        let mut i = 0;
        loop {
            let mut adapter: *mut c_void = std::ptr::null_mut();
            if enum_adapters(factory, i, &mut adapter) < 0 || adapter.is_null() {
                break;
            }
            let get_desc: GetDesc1 = std::mem::transmute(vfn(adapter, 10));
            let mut d: DXGI_ADAPTER_DESC1 = std::mem::zeroed();
            if get_desc(adapter, &mut d) >= 0 && d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE == 0 {
                let luid = format!("luid_0x{:08x}_0x{:08x}", d.LuidHigh as u32, d.LuidLow);
                if !out.iter().any(|a: &Adapter| a.luid == luid) {
                    out.push(Adapter {
                        name: from_wide_buf(&d.Description),
                        luid,
                        dedicated: d.DedicatedVideoMemory as u64,
                        shared: d.SharedSystemMemory as u64,
                    });
                }
            }
            let release: Release = std::mem::transmute(vfn(adapter, 2));
            release(adapter);
            i += 1;
        }
        let release: Release = std::mem::transmute(vfn(factory, 2));
        release(factory);
    }
    out
}

fn drive_space(letter: &str) -> (u64, u64) {
    let root = wide(&format!("{letter}\\"));
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    unsafe {
        GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free);
    }
    (total, free)
}

fn wifi_details() -> Option<WifiInfo> {
    let mut c = std::process::Command::new("netsh");
    c.args(["wlan", "show", "interfaces"]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let out = c.output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut w = WifiInfo::default();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(" : ") else { continue };
        let (k, v) = (k.trim(), v.trim().to_string());
        match k {
            "SSID" => w.ssid = v,
            "Signal" => w.signal = v,
            "Band" => w.band = v,
            "Radio type" => w.radio = v,
            "Receive rate (Mbps)" => w.rx_mbps = v,
            "Transmit rate (Mbps)" => w.tx_mbps = v,
            "State" => w.state = v,
            _ => {}
        }
    }
    (!w.state.is_empty()).then_some(w)
}

// ---------------------------------------------------------------- snapshot ---

#[derive(Clone, Default)]
pub struct CpuInfo {
    pub name: String,
    pub base_mhz: u32,
    pub cur_mhz: u32,
    pub cores: u32,
    pub logical: u32,
    pub util: f32,
    pub per_core: Vec<f32>,
    pub hist: Vec<f32>,
}

#[derive(Clone)]
pub struct DiskInfo {
    pub id: String,
    pub title: String,
    pub active: f32,
    pub read: f64,
    pub write: f64,
    pub total: u64,
    pub free: u64,
    pub hist: Vec<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum NetKind {
    WiFi,
    Ethernet,
    Bluetooth,
    Virtual,
}

#[derive(Clone, Default)]
pub struct WifiInfo {
    pub ssid: String,
    pub signal: String,
    pub band: String,
    pub radio: String,
    pub rx_mbps: String,
    pub tx_mbps: String,
    pub state: String,
}

#[derive(Clone)]
pub struct NetInfo {
    pub id: String,
    pub name: String,
    pub kind: NetKind,
    pub recv: f64,
    pub sent: f64,
    pub link_bps: f64,
    pub hist_recv: Vec<f32>,
    pub hist_sent: Vec<f32>,
    pub wifi: Option<WifiInfo>,
}

#[derive(Clone)]
pub struct GpuInfo {
    pub id: String,
    pub name: String,
    pub util: f32,
    pub engines: Vec<(String, f32)>,
    pub ded_used: u64,
    pub ded_total: u64,
    pub shared_used: u64,
    pub shared_total: u64,
    pub hist: Vec<f32>,
}

/// Where "Cached" memory lives (Task Manager's Cached = standby + modified).
#[derive(Clone, Default)]
pub struct CacheInfo {
    pub standby_core: u64,
    pub standby_normal: u64,
    pub standby_reserve: u64,
    pub modified: u64,
    pub free_zero: u64,
    pub system_cache: u64,
}

impl CacheInfo {
    pub fn standby(&self) -> u64 {
        self.standby_core + self.standby_normal + self.standby_reserve
    }
    pub fn cached(&self) -> u64 {
        self.standby() + self.modified
    }
}

#[derive(Clone, Default)]
pub struct Snapshot {
    pub cache: CacheInfo,
    /// % of CPU time spent in driver deferred calls / hardware interrupts.
    pub dpc: f32,
    pub interrupt: f32,
    /// Pages read back from disk per second (hard faults). High = stutter.
    pub hard_faults: f32,
    pub cpu: CpuInfo,
    pub mem: MemInfo,
    pub mem_hist: Vec<f32>,
    pub disks: Vec<DiskInfo>,
    pub nets: Vec<NetInfo>,
    pub gpus: Vec<GpuInfo>,
    /// GPU % per process ID, like Task Manager's GPU column.
    pub proc_gpu: HashMap<u32, f32>,
    pub uptime_s: u64,
    pub ready: bool,
}

#[derive(Default)]
struct History(HashMap<String, VecDeque<f32>>);

impl History {
    fn push(&mut self, key: &str, v: f32) -> Vec<f32> {
        let h = self.0.entry(key.to_string()).or_insert_with(|| VecDeque::from(vec![0.0; HISTORY]));
        h.push_back(v);
        while h.len() > HISTORY {
            h.pop_front();
        }
        h.iter().copied().collect()
    }
}

fn net_kind(name: &str) -> Option<NetKind> {
    let n = name.to_lowercase();
    if ["isatap", "teredo", "6to4", "loopback", "kernel debug"].iter().any(|s| n.contains(s)) {
        return None;
    }
    Some(if ["wi-fi", "wifi", "wireless", "wlan", "802.11"].iter().any(|s| n.contains(s)) {
        NetKind::WiFi
    } else if n.contains("bluetooth") {
        NetKind::Bluetooth
    } else if ["virtual", "hyper-v", "vethernet", "wan miniport", "tap-", "tailscale", "vpn", "wireguard", "zerotier", "vmware", "virtualbox", "npcap"]
        .iter()
        .any(|s| n.contains(s))
    {
        NetKind::Virtual
    } else {
        NetKind::Ethernet
    })
}

/// "Compute_0" -> "Compute", "VideoDecode" -> "Video Decode".
fn engine_label(engtype: &str) -> String {
    let base = engtype.trim_end_matches(|c: char| c.is_ascii_digit()).trim_end_matches('_');
    match base {
        "VideoDecode" => "Video Decode".into(),
        "VideoEncode" => "Video Encode".into(),
        "VideoProcessing" => "Video Processing".into(),
        "LegacyOverlay" => "Overlay".into(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- monitor ---

pub struct Monitor {
    shared: Arc<Mutex<Snapshot>>,
}

impl Monitor {
    pub fn start() -> Self {
        let shared = Arc::new(Mutex::new(Snapshot::default()));
        let out = shared.clone();
        std::thread::spawn(move || run(out));
        Monitor { shared }
    }
    pub fn snapshot(&self) -> Snapshot {
        self.shared.lock().map(|s| s.clone()).unwrap_or_default()
    }
}

fn run(out: Arc<Mutex<Snapshot>>) {
    let cpu_name = reg_string("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "ProcessorNameString")
        .unwrap_or_else(|| "CPU".into());
    let base_mhz = reg_dword("HARDWARE\\DESCRIPTION\\System\\CentralProcessor\\0", "~MHz").unwrap_or(0);
    let cores = physical_cores();
    let adapters = gpu_adapters();

    let Some(q) = Query::open() else { return };
    let cpu_util = q
        .add("\\Processor Information(_Total)\\% Processor Utility")
        .or_else(|| q.add("\\Processor(_Total)\\% Processor Time"));
    let cpu_perf = q.add("\\Processor Information(_Total)\\% Processor Performance");
    let cpu_cores = q
        .add("\\Processor Information(*)\\% Processor Utility")
        .or_else(|| q.add("\\Processor(*)\\% Processor Time"));
    let disk_idle = q.add("\\PhysicalDisk(*)\\% Idle Time");
    let disk_read = q.add("\\PhysicalDisk(*)\\Disk Read Bytes/sec");
    let disk_write = q.add("\\PhysicalDisk(*)\\Disk Write Bytes/sec");
    let net_recv = q.add("\\Network Interface(*)\\Bytes Received/sec");
    let net_sent = q.add("\\Network Interface(*)\\Bytes Sent/sec");
    let net_bw = q.add("\\Network Interface(*)\\Current Bandwidth");
    let gpu_eng = q.add("\\GPU Engine(*)\\Utilization Percentage");
    let gpu_ded = q.add("\\GPU Adapter Memory(*)\\Dedicated Usage");
    let gpu_shared = q.add("\\GPU Adapter Memory(*)\\Shared Usage");
    let dpc = q.add("\\Processor Information(_Total)\\% DPC Time").or_else(|| q.add("\\Processor(_Total)\\% DPC Time"));
    let intr = q
        .add("\\Processor Information(_Total)\\% Interrupt Time")
        .or_else(|| q.add("\\Processor(_Total)\\% Interrupt Time"));
    let pages_in = q.add("\\Memory\\Pages Input/sec");
    let sb_core = q.add("\\Memory\\Standby Cache Core Bytes");
    let sb_normal = q.add("\\Memory\\Standby Cache Normal Priority Bytes");
    let sb_reserve = q.add("\\Memory\\Standby Cache Reserve Bytes");
    let modified = q.add("\\Memory\\Modified Page List Bytes");
    let free_zero = q.add("\\Memory\\Free & Zero Page List Bytes");
    let sys_cache = q.add("\\Memory\\Cache Bytes");
    let one = |c: &Option<Counter>| c.as_ref().and_then(|c| c.total()).unwrap_or(0.0);
    let mut watcher = crate::health::Watcher::new();

    let read = |c: &Option<Counter>| c.as_ref().map(|c| c.read()).unwrap_or_default();

    let mut hist = History::default();
    let mut wifi: Option<WifiInfo> = None;
    let mut tick: u64 = 0;
    q.collect();

    loop {
        std::thread::sleep(Duration::from_secs(1));
        q.collect();

        // ---- CPU
        let util = cpu_util.as_ref().and_then(|c| c.total()).unwrap_or(0.0).clamp(0.0, 100.0) as f32;
        let perf = cpu_perf.as_ref().and_then(|c| c.total()).unwrap_or(100.0);
        let mut per: Vec<(u32, u32, f32)> = read(&cpu_cores)
            .into_iter()
            .filter(|(n, _)| !n.contains("_Total"))
            .map(|(n, v)| {
                let mut it = n.split(',');
                let a = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
                let b = it.next().and_then(|x| x.trim().parse().ok()).unwrap_or(0);
                (a, b, v.clamp(0.0, 100.0) as f32)
            })
            .collect();
        per.sort_by_key(|(a, b, _)| (*a, *b));
        let per_core: Vec<f32> = per.into_iter().map(|(_, _, v)| v).collect();
        let cpu = CpuInfo {
            name: cpu_name.clone(),
            base_mhz,
            cur_mhz: (base_mhz as f64 * perf / 100.0) as u32,
            cores,
            logical: per_core.len() as u32,
            util,
            hist: hist.push("cpu", util),
            per_core,
        };

        // ---- Memory
        let mem = sys::memory();
        let used_pct = if mem.usable_total > 0 {
            (mem.usable_total - mem.available) as f32 / mem.usable_total as f32 * 100.0
        } else {
            0.0
        };
        let mem_hist = hist.push("mem", used_pct);

        // ---- Disks
        let reads: HashMap<String, f64> = read(&disk_read).into_iter().collect();
        let writes: HashMap<String, f64> = read(&disk_write).into_iter().collect();
        let mut disks: Vec<DiskInfo> = read(&disk_idle)
            .into_iter()
            .filter(|(n, _)| n != "_Total")
            .map(|(n, idle)| {
                let letters: Vec<&str> = n.split_whitespace().filter(|t| t.ends_with(':')).collect();
                let num = n.split_whitespace().next().unwrap_or("?").to_string();
                let (mut total, mut free) = (0, 0);
                for l in &letters {
                    let (t, f) = drive_space(l);
                    total += t;
                    free += f;
                }
                let active = (100.0 - idle).clamp(0.0, 100.0) as f32;
                let id = format!("disk:{n}");
                DiskInfo {
                    title: if letters.is_empty() { format!("Disk {num}") } else { format!("Disk {num} ({})", letters.join(" ")) },
                    active,
                    read: reads.get(&n).copied().unwrap_or(0.0),
                    write: writes.get(&n).copied().unwrap_or(0.0),
                    total,
                    free,
                    hist: hist.push(&id, active),
                    id,
                }
            })
            .collect();
        disks.sort_by(|a, b| a.title.cmp(&b.title));

        // ---- Network
        if tick % 5 == 0 {
            wifi = wifi_details();
        }
        let sent: HashMap<String, f64> = read(&net_sent).into_iter().collect();
        let bw: HashMap<String, f64> = read(&net_bw).into_iter().collect();
        let mut nets: Vec<NetInfo> = Vec::new();
        let mut wifi_given = false;
        for (n, recv) in read(&net_recv) {
            let Some(kind) = net_kind(&n) else { continue };
            let s = sent.get(&n).copied().unwrap_or(0.0);
            let id = format!("net:{n}");
            let w = if kind == NetKind::WiFi && !wifi_given {
                wifi_given = true;
                wifi.clone()
            } else {
                None
            };
            nets.push(NetInfo {
                name: n.replace('[', "(").replace(']', ")").replace('_', " "),
                kind,
                recv,
                sent: s,
                link_bps: bw.get(&n).copied().unwrap_or(0.0),
                hist_recv: hist.push(&format!("{id}:r"), recv as f32),
                hist_sent: hist.push(&format!("{id}:s"), s as f32),
                wifi: w,
                id,
            });
        }
        let order = |k: NetKind| match k {
            NetKind::WiFi => 0,
            NetKind::Ethernet => 1,
            NetKind::Virtual => 2,
            NetKind::Bluetooth => 3,
        };
        nets.sort_by(|a, b| order(a.kind).cmp(&order(b.kind)).then(a.name.cmp(&b.name)));
        // Hide virtual / Bluetooth adapters that have never carried any traffic.
        nets.retain(|n| {
            matches!(n.kind, NetKind::WiFi | NetKind::Ethernet)
                || n.hist_recv.iter().chain(n.hist_sent.iter()).any(|v| *v > 0.0)
        });

        // ---- GPU
        let mut per_engine: HashMap<(String, String), f64> = HashMap::new(); // (luid, engine) -> %
        let mut per_proc_engine: HashMap<(u32, String, String), f64> = HashMap::new();
        for (n, v) in read(&gpu_eng) {
            let pid: u32 = n
                .strip_prefix("pid_")
                .and_then(|r| r.split('_').next())
                .and_then(|p| p.parse().ok())
                .unwrap_or(0);
            let Some(li) = n.find("luid_") else { continue };
            let luid: String = n[li..].chars().take(26).collect::<String>().to_lowercase();
            let eng = n.split("engtype_").nth(1).map(engine_label).unwrap_or_default();
            *per_engine.entry((luid.clone(), eng.clone())).or_default() += v;
            *per_proc_engine.entry((pid, luid, eng)).or_default() += v;
        }
        let mut proc_gpu: HashMap<u32, f32> = HashMap::new();
        for ((pid, _, _), v) in per_proc_engine {
            let e = proc_gpu.entry(pid).or_default();
            *e = e.max(v.clamp(0.0, 100.0) as f32);
        }
        let sum_by_luid = |items: Vec<(String, f64)>| {
            let mut m: HashMap<String, f64> = HashMap::new();
            for (n, v) in items {
                if let Some(li) = n.find("luid_") {
                    let luid: String = n[li..].chars().take(26).collect::<String>().to_lowercase();
                    *m.entry(luid).or_default() += v;
                }
            }
            m
        };
        let ded = sum_by_luid(read(&gpu_ded));
        let shr = sum_by_luid(read(&gpu_shared));
        let mut gpus = Vec::new();
        for (i, a) in adapters.iter().enumerate() {
            let mut engines: HashMap<String, f32> = HashMap::new();
            for ((luid, eng), v) in &per_engine {
                if luid == &a.luid {
                    let e = engines.entry(eng.clone()).or_default();
                    *e = e.max(v.clamp(0.0, 100.0) as f32);
                }
            }
            let util = engines.values().copied().fold(0.0, f32::max);
            let mut engines: Vec<(String, f32)> = engines.into_iter().collect();
            engines.sort_by(|x, y| y.1.partial_cmp(&x.1).unwrap_or(std::cmp::Ordering::Equal));
            let id = format!("gpu:{i}");
            gpus.push(GpuInfo {
                name: a.name.clone(),
                util,
                engines,
                ded_used: ded.get(&a.luid).copied().unwrap_or(0.0) as u64,
                ded_total: a.dedicated,
                shared_used: shr.get(&a.luid).copied().unwrap_or(0.0) as u64,
                shared_total: a.shared,
                hist: hist.push(&id, util),
                id,
            });
        }

        let snap = Snapshot {
            cache: CacheInfo {
                standby_core: one(&sb_core) as u64,
                standby_normal: one(&sb_normal) as u64,
                standby_reserve: one(&sb_reserve) as u64,
                modified: one(&modified) as u64,
                free_zero: one(&free_zero) as u64,
                system_cache: one(&sys_cache) as u64,
            },
            dpc: one(&dpc).clamp(0.0, 100.0) as f32,
            interrupt: one(&intr).clamp(0.0, 100.0) as f32,
            hard_faults: one(&pages_in) as f32,
            cpu,
            mem,
            mem_hist,
            disks,
            nets,
            gpus,
            proc_gpu,
            uptime_s: unsafe { GetTickCount64() } / 1000,
            ready: true,
        };
        watcher.observe(&snap);
        if let Ok(mut s) = out.lock() {
            *s = snap;
        }
        tick += 1;
    }
}
