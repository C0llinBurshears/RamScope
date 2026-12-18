// Hide the black console window in release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(not(any(windows, feature = "check_win")))]
compile_error!("RamScope only runs on Windows.");

mod cache_ui;
mod health;
mod health_ui;
mod optimize;
mod perf;
mod perf_ui;
mod services_ui;
mod startup_ui;
mod sys;
mod winx;

use eframe::egui::{self, Align, Align2, Color32, Layout, RichText, Sense, Stroke};
use egui_extras::{Column, TableBuilder};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use sys::{MemInfo, Proc};

// ------------------------------------------------------------- helpers ---

pub fn fmt_bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let f = b as f64;
    if f >= K * K * K {
        format!("{:.2} GB", f / (K * K * K))
    } else if f >= K * K {
        format!("{:.1} MB", f / (K * K))
    } else if f >= K {
        format!("{:.0} KB", f / K)
    } else {
        format!("{b} B")
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Core,
    Vm,
    Service,
    App,
}

impl Kind {
    fn label(self) -> &'static str {
        match self {
            Kind::Core => "Windows core",
            Kind::Vm => "Virtual machine",
            Kind::Service => "Background service",
            Kind::App => "App",
        }
    }
    fn color(self) -> Color32 {
        match self {
            Kind::Core => Color32::from_rgb(230, 110, 110),
            Kind::Vm => Color32::from_rgb(190, 140, 255),
            Kind::Service => Color32::from_rgb(120, 170, 255),
            Kind::App => Color32::from_rgb(130, 210, 140),
        }
    }
}

const CORE_NAMES: &[&str] = &[
    "system idle process", "system", "registry", "memory compression", "secure system",
    "smss.exe", "csrss.exe", "wininit.exe", "services.exe", "lsass.exe", "lsaiso.exe",
    "winlogon.exe", "fontdrvhost.exe", "dwm.exe", "interrupts",
];

fn kind_of(p: &Proc) -> Kind {
    let n = p.name.to_lowercase();
    if p.pid == 0 || p.pid == 4 || CORE_NAMES.contains(&n.as_str()) {
        Kind::Core
    } else if n.starts_with("vmmem") || n.starts_with("vmwp") || n == "vmcompute.exe" {
        Kind::Vm
    } else if p.session == 0 {
        Kind::Service
    } else {
        Kind::App
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Safety {
    Never,
    Careful,
    Safe,
}

impl Safety {
    fn label(self) -> &'static str {
        match self {
            Safety::Never => "Never",
            Safety::Careful => "Careful",
            Safety::Safe => "Safe",
        }
    }
    fn color(self) -> Color32 {
        match self {
            Safety::Never => Color32::from_rgb(240, 100, 100),
            Safety::Careful => Color32::from_rgb(240, 180, 90),
            Safety::Safe => Color32::from_rgb(130, 210, 140),
        }
    }
}

/// Is it OK to end this process, and why.
fn safety(p: &Proc, kind: Kind, path: Option<&str>) -> (Safety, &'static str) {
    use Safety::*;
    if p.pid == std::process::id() {
        return (Never, "This is RamScope itself.");
    }
    if kind == Kind::Core {
        return (Never, "Core part of Windows. Ending it freezes the PC or causes a blue screen. RamScope won't end it.");
    }
    if kind == Kind::Vm {
        return (Careful, "WSL / Docker virtual machine. Use Optimize (it runs `wsl --shutdown`) instead of ending it here.");
    }
    let n = p.name.to_lowercase();
    let known: Option<(Safety, &'static str)> = match n.as_str() {
        "explorer.exe" => Some((Careful, "Your taskbar, Start button and desktop. They vanish until Windows restarts it (usually within seconds). Open File Explorer windows close.")),
        "svchost.exe" => Some((Careful, "Runs Windows services (Wi-Fi, sound, updates, ...). Ending one can break that feature until you restart.")),
        "audiodg.exe" => Some((Careful, "Windows audio. Sound cuts out for a moment, then comes back.")),
        "ctfmon.exe" | "textinputhost.exe" => Some((Careful, "Keyboard and typing input. Typing in some apps may stop working until it restarts.")),
        "sihost.exe" | "taskhostw.exe" | "shellexperiencehost.exe" | "startmenuexperiencehost.exe" | "shellhost.exe" =>
            Some((Careful, "Part of the Windows desktop (Start menu, notifications). It restarts itself, but things may glitch.")),
        "searchhost.exe" | "searchindexer.exe" | "searchapp.exe" | "runtimebroker.exe" | "wmiprvse.exe" | "dllhost.exe" | "backgroundtaskhost.exe" =>
            Some((Safe, "Windows helper that restarts itself when needed. Ending it is harmless.")),
        "msmpeng.exe" | "nissrv.exe" | "securityhealthservice.exe" | "mssense.exe" =>
            Some((Careful, "Windows Security / Defender. Protected: Windows won't let anything end it.")),
        "spoolsv.exe" => Some((Careful, "Printing. Printers stop working until you restart.")),
        "conhost.exe" => Some((Careful, "Belongs to a command window. Ending it closes that window.")),
        _ => None,
    };
    if let Some(k) = known {
        return k;
    }
    let in_windows = path.map(|s| s.to_lowercase().starts_with("c:\\windows\\")).unwrap_or(false);
    if in_windows {
        return (Careful, "Part of Windows. It usually comes back on its own, but something may stop working until you restart.");
    }
    if kind == Kind::Service {
        return (Careful, "Background service from another program (driver helper, updater, antivirus...). Usually fine, but that program may misbehave until you restart.");
    }
    (Safe, "Safe to end. You'd only lose unsaved work in this program.")
}

/// Processes that Task Manager's normal "Processes" tab doesn't show you.
fn hidden_from_task_manager(p: &Proc) -> bool {
    let n = p.name.to_lowercase();
    p.pid == 0
        || p.pid == 4
        || n == "registry"
        || n == "memory compression"
        || n == "secure system"
        || n.starts_with("vmmem")
}

fn tip_for(name: &str) -> Option<&'static str> {
    Some(match name.to_lowercase().as_str() {
        "memory compression" => "Windows squeezes RAM from idle apps into this process instead of writing it to disk. Big number = lots of apps sitting in the background.",
        "system" => "The Windows kernel and drivers. Their own RAM is shown in the bar above, not here.",
        "registry" => "Holds the Windows registry in memory.",
        "secure system" => "Virtualization-based security (Core isolation / Credential Guard).",
        "system idle process" => "Not real work: its CPU % is how idle your CPU is.",
        "vmmem" | "vmmemwsl" => "WSL, Docker or Hyper-V virtual machines. Often several GB. `wsl --shutdown` frees it.",
        "svchost.exe" => "Hosts many Windows services. Turn on \"Group by name\" to see their total.",
        "msmpeng.exe" => "Microsoft Defender antivirus.",
        "dwm.exe" => "Desktop Window Manager: draws everything on your screen.",
        "searchindexer.exe" => "Windows Search indexing your files.",
        _ => return None,
    })
}

// ---------------------------------------------------------------- rows ---

struct Row {
    name: String,
    description: String,
    company: String,
    user: String,
    window: String,
    status: &'static str,
    pid: Option<u32>,
    parent_pid: Option<u32>,
    count: u32,
    kind: Kind,
    safety: Safety,
    safety_why: &'static str,
    hidden: bool,
    cpu: f32,
    gpu: f32,
    io: f64,
    private_ws: u64,
    working_set: u64,
    commit: u64,
    threads: u32,
    handles: u32,
    session: Option<u32>,
    path: Option<String>,
}

/// Every column the process list can show. Right-click the header to pick.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Col {
    Name,
    Description,
    Pid,
    Status,
    Kind,
    Safety,
    Cpu,
    Gpu,
    Private,
    Disk,
    WorkingSet,
    Commit,
    Threads,
    Handles,
    User,
    Publisher,
    Window,
    Path,
}

impl Col {
    const ALL: [Col; 18] = [
        Col::Name, Col::Description, Col::Pid, Col::Status, Col::Kind, Col::Safety, Col::Cpu, Col::Gpu,
        Col::Private, Col::Disk, Col::WorkingSet, Col::Commit, Col::Threads, Col::Handles, Col::User,
        Col::Publisher, Col::Window, Col::Path,
    ];
    fn title(self, grouped: bool) -> &'static str {
        match self {
            Col::Name => "Name",
            Col::Description => "Description",
            Col::Pid => if grouped { "Count" } else { "PID" },
            Col::Status => "Status",
            Col::Kind => "Type",
            Col::Safety => "Safe to end?",
            Col::Cpu => "CPU",
            Col::Gpu => "GPU",
            Col::Private => "Private RAM",
            Col::Disk => "Disk",
            Col::WorkingSet => "Working set",
            Col::Commit => "Commit",
            Col::Threads => "Threads",
            Col::Handles => "Handles",
            Col::User => "User",
            Col::Publisher => "Publisher",
            Col::Window => "Window title",
            Col::Path => "Path",
        }
    }
    fn key(self) -> &'static str {
        match self {
            Col::Name => "name",
            Col::Description => "description",
            Col::Pid => "pid",
            Col::Status => "status",
            Col::Kind => "type",
            Col::Safety => "safety",
            Col::Cpu => "cpu",
            Col::Gpu => "gpu",
            Col::Private => "private",
            Col::Disk => "disk",
            Col::WorkingSet => "workingset",
            Col::Commit => "commit",
            Col::Threads => "threads",
            Col::Handles => "handles",
            Col::User => "user",
            Col::Publisher => "publisher",
            Col::Window => "window",
            Col::Path => "path",
        }
    }
    fn width(self) -> f32 {
        match self {
            Col::Name => 210.0,
            Col::Description | Col::Window => 190.0,
            Col::Pid | Col::Cpu | Col::Gpu => 58.0,
            Col::Status => 105.0,
            Col::Kind => 130.0,
            Col::Safety => 90.0,
            Col::Private => 120.0,
            Col::Disk | Col::WorkingSet | Col::Commit => 88.0,
            Col::Threads | Col::Handles => 64.0,
            Col::User => 110.0,
            Col::Publisher => 150.0,
            Col::Path => 260.0,
        }
    }
    fn numeric(self) -> bool {
        matches!(
            self,
            Col::Pid | Col::Cpu | Col::Gpu | Col::Private | Col::Disk | Col::WorkingSet | Col::Commit | Col::Threads | Col::Handles
        )
    }
    fn default_on(self) -> bool {
        !matches!(self, Col::WorkingSet | Col::Commit | Col::Threads | Col::Handles | Col::Publisher | Col::Window)
    }
    fn tip(self) -> Option<&'static str> {
        Some(match self {
            Col::Safety => "Safe: only that program closes. Careful: a Windows feature may stop until restart. Never: crashes Windows. Hover a row's rating for the reason.",
            Col::Gpu => "Busiest GPU engine this process is using, like Task Manager's GPU column.",
            Col::Private => "RAM only this process uses. Same as Task Manager's \"Memory\" column.",
            Col::Disk => "Data the process is reading + writing per second (files, disk and devices).",
            Col::WorkingSet => "All RAM the process touches, including DLLs shared with other processes.",
            Col::Commit => "Memory the process has claimed, whether it's in RAM or the page file.",
            Col::Status => "Suspended, Not responding (frozen window) or Efficiency mode.",
            Col::Description => "The program's friendly name from its file.",
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Filter {
    All,
    Hidden,
    Core,
    Services,
    Apps,
}

type Key = (u32, i64);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
    Startup,
    Services,
    Health,
}

impl Tab {
    const ALL: [(Tab, &'static str, &'static str); 5] = [
        (Tab::Processes, "Processes", "processes"),
        (Tab::Performance, "Performance", "performance"),
        (Tab::Startup, "Startup apps", "startup"),
        (Tab::Services, "Services", "services"),
        (Tab::Health, "Health log", "health"),
    ];
    fn key(self) -> &'static str {
        Tab::ALL.iter().find(|t| t.0 == self).map(|t| t.2).unwrap_or("processes")
    }
    fn from_key(k: &str) -> Tab {
        Tab::ALL.iter().find(|t| t.2 == k).map(|t| t.0).unwrap_or(Tab::Processes)
    }
}

struct KillRequest {
    pid: u32,
    name: String,
    safety: Safety,
    why: &'static str,
    tree: bool,
}

struct AffinityEdit {
    pid: u32,
    name: String,
    mask: usize,
    all: usize,
}

/// Things the right-click menu asks for; carried out after the table is drawn.
enum Action {
    EndTask(u32, String),
    Kill(KillRequest),
    RestartExplorer,
    Suspend(u32, String),
    Resume(u32, String),
    Eco(u32, String, bool),
    Priority(u32, String, u32),
    Affinity(u32, String),
    Trim(u32, String),
    GoServices(u32),
    Properties(String),
    Search(String, String),
    Status(String),
}

#[derive(Clone, Default)]
struct Meta {
    description: String,
    company: String,
    user: String,
}

struct Settings {
    always_on_top: bool,
    default_tab: Tab,
    cols: HashSet<Col>,
}

fn settings_path() -> Option<std::path::PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| std::path::PathBuf::from(d).join("RamScope").join("settings.txt"))
}

fn load_settings() -> Settings {
    let mut s = Settings {
        always_on_top: false,
        default_tab: Tab::Processes,
        cols: Col::ALL.iter().copied().filter(|c| c.default_on()).collect(),
    };
    let Some(text) = settings_path().and_then(|p| std::fs::read_to_string(p).ok()) else { return s };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "always_on_top" => s.always_on_top = v.trim() == "1",
            "default_tab" => s.default_tab = Tab::from_key(v.trim()),
            "columns" => {
                let set: HashSet<Col> = v.split(',').filter_map(|k| Col::ALL.iter().copied().find(|c| c.key() == k.trim())).collect();
                if !set.is_empty() {
                    s.cols = set;
                }
            }
            _ => {}
        }
    }
    s.cols.insert(Col::Name);
    s
}

fn save_settings(s: &Settings) {
    let Some(p) = settings_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let cols: Vec<&str> = Col::ALL.iter().filter(|c| s.cols.contains(c)).map(|c| c.key()).collect();
    let _ = std::fs::write(
        p,
        format!(
            "always_on_top={}\ndefault_tab={}\ncolumns={}\n",
            if s.always_on_top { 1 } else { 0 },
            s.default_tab.key(),
            cols.join(",")
        ),
    );
}

/// Looks up friendly names, publishers and owners on a background thread
/// (reading file version info is slow-ish, so it never blocks the window).
fn start_meta_worker() -> (mpsc::Sender<(Key, Option<String>)>, Arc<Mutex<HashMap<Key, Meta>>>) {
    let (tx, rx) = mpsc::channel::<(Key, Option<String>)>();
    let map: Arc<Mutex<HashMap<Key, Meta>>> = Arc::new(Mutex::new(HashMap::new()));
    let out = map.clone();
    std::thread::spawn(move || {
        let mut files: HashMap<String, winx::FileInfo> = HashMap::new();
        for (key, path) in rx {
            let fi = path
                .map(|p| files.entry(p.clone()).or_insert_with(|| winx::file_info(&p)).clone())
                .unwrap_or_default();
            let user = match key.0 {
                0 | 4 => "SYSTEM".to_string(),
                pid => winx::process_user(pid).unwrap_or_default(),
            };
            let description = match key.0 {
                0 => "Time the CPU spends idle".to_string(),
                4 => "Windows kernel & drivers".to_string(),
                _ => fi.description,
            };
            if let Ok(mut m) = out.lock() {
                m.insert(key, Meta { description, company: fi.company, user });
            }
        }
    });
    (tx, map)
}

struct RamScope {
    procs: Vec<Proc>,
    mem: MemInfo,
    prev_cpu: HashMap<Key, u64>,
    cpu: HashMap<Key, f32>,
    prev_io: HashMap<Key, u64>,
    io: HashMap<Key, f64>,
    paths: HashMap<Key, Option<String>>,
    wins: HashMap<u32, winx::WinInfo>,
    meta: Arc<Mutex<HashMap<Key, Meta>>>,
    meta_tx: mpsc::Sender<(Key, Option<String>)>,
    last_sample: Instant,
    interval_s: f32,
    paused: bool,
    ncpu: f64,
    admin: bool,

    settings: Settings,
    search: String,
    group: bool,
    filter: Filter,
    sort: Col,
    desc: bool,
    selected: Option<String>,
    kill: Option<KillRequest>,
    affinity: Option<AffinityEdit>,
    run_open: bool,
    run_text: String,
    run_admin: bool,
    plan: Option<optimize::Plan>,
    monitor: perf::Monitor,
    snap: perf::Snapshot,
    tab: Tab,
    perf_sel: String,
    show_cache: bool,
    health_hidden: HashSet<health::Cat>,
    health_sel: Option<String>,
    services: services_ui::State,
    startup: startup_ui::State,
    replace_tm: bool,
    autostart: bool,
    start_minimized: bool,
    first_frame: bool,
    applied: Option<optimize::Applied>,
    status: Option<(String, Instant)>,
}

impl RamScope {
    fn new(start_minimized: bool) -> Self {
        let settings = load_settings();
        let (meta_tx, meta) = start_meta_worker();
        let mut s = Self {
            procs: Vec::new(),
            mem: MemInfo::default(),
            prev_cpu: HashMap::new(),
            cpu: HashMap::new(),
            prev_io: HashMap::new(),
            io: HashMap::new(),
            paths: HashMap::new(),
            wins: HashMap::new(),
            meta,
            meta_tx,
            last_sample: Instant::now(),
            interval_s: 1.0,
            paused: false,
            ncpu: std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1) as f64,
            admin: sys::is_admin(),
            tab: settings.default_tab,
            settings,
            search: String::new(),
            group: false,
            filter: Filter::All,
            sort: Col::Private,
            desc: true,
            selected: None,
            kill: None,
            affinity: None,
            run_open: false,
            run_text: String::new(),
            run_admin: false,
            plan: None,
            monitor: perf::Monitor::start(),
            snap: perf::Snapshot::default(),
            perf_sel: "cpu".into(),
            show_cache: false,
            health_hidden: [health::Cat::Other].into_iter().collect(),
            health_sel: None,
            services: services_ui::State::default(),
            startup: startup_ui::State::default(),
            replace_tm: winx::replaces_task_manager(),
            autostart: winx::starts_with_windows(),
            start_minimized,
            first_frame: true,
            applied: None,
            status: None,
        };
        s.refresh();
        s
    }

    fn refresh(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_sample).as_secs_f64().max(0.001);
        self.last_sample = now;

        let procs = sys::processes();
        let mut prev = HashMap::with_capacity(procs.len());
        let mut prev_io = HashMap::with_capacity(procs.len());
        self.cpu.clear();
        self.io.clear();
        for p in &procs {
            let key = (p.pid, p.create_time);
            if let Some(old) = self.prev_cpu.get(&key) {
                let used = p.cpu_time.saturating_sub(*old) as f64; // 100 ns ticks
                let pct = used / (elapsed * 1e7 * self.ncpu) * 100.0;
                self.cpu.insert(key, pct.clamp(0.0, 100.0) as f32);
            }
            if let Some(old) = self.prev_io.get(&key) {
                self.io.insert(key, p.io_bytes.saturating_sub(*old) as f64 / elapsed);
            }
            prev.insert(key, p.cpu_time);
            prev_io.insert(key, p.io_bytes);
            if !self.paths.contains_key(&key) {
                let path = sys::exe_path(p.pid);
                let _ = self.meta_tx.send((key, path.clone()));
                self.paths.insert(key, path);
            }
        }
        self.paths.retain(|k, _| prev.contains_key(k));
        if let Ok(mut m) = self.meta.lock() {
            m.retain(|k, _| prev.contains_key(k));
        }
        self.prev_cpu = prev;
        self.prev_io = prev_io;
        self.procs = procs;
        self.mem = sys::memory();
        self.wins = winx::windows_by_pid();
    }

    fn rows(&self) -> Vec<Row> {
        let meta = self.meta.lock().map(|m| m.clone()).unwrap_or_default();
        let q = self.search.trim().to_lowercase();
        let mut rows: Vec<Row> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for p in &self.procs {
            let key = (p.pid, p.create_time);
            let kind = kind_of(p);
            let ok = match self.filter {
                Filter::All => true,
                Filter::Hidden => hidden_from_task_manager(p),
                Filter::Core => kind == Kind::Core,
                Filter::Services => kind == Kind::Service,
                Filter::Apps => kind == Kind::App,
            };
            if !ok {
                continue;
            }
            let path = self.paths.get(&key).and_then(|o| o.as_ref());
            let m = meta.get(&key).cloned().unwrap_or_default();
            let win = self.wins.get(&p.pid);
            if !q.is_empty() {
                let hit = p.name.to_lowercase().contains(&q)
                    || p.pid.to_string() == q
                    || m.description.to_lowercase().contains(&q)
                    || win.map(|w| w.title.to_lowercase().contains(&q)).unwrap_or(false)
                    || path.map(|s| s.to_lowercase().contains(&q)).unwrap_or(false);
                if !hit {
                    continue;
                }
            }
            let cpu = self.cpu.get(&key).copied().unwrap_or(0.0);
            let (safe, safe_why) = safety(p, kind, path.map(|s| s.as_str()));
            let status = if p.suspended {
                "Suspended"
            } else if win.map(|w| w.hung).unwrap_or(false) {
                "Not responding"
            } else {
                ""
            };
            let fresh = Row {
                name: p.name.clone(),
                description: m.description,
                company: m.company,
                user: m.user,
                window: win.map(|w| w.title.clone()).unwrap_or_default(),
                status,
                pid: Some(p.pid),
                parent_pid: Some(p.parent_pid),
                count: 1,
                kind,
                safety: safe,
                safety_why: safe_why,
                hidden: hidden_from_task_manager(p),
                cpu,
                gpu: self.snap.proc_gpu.get(&p.pid).copied().unwrap_or(0.0),
                io: self.io.get(&key).copied().unwrap_or(0.0),
                private_ws: p.private_ws,
                working_set: p.working_set,
                commit: p.commit,
                threads: p.threads,
                handles: p.handles,
                session: Some(p.session),
                path: path.cloned(),
            };
            if !self.group {
                rows.push(fresh);
                continue;
            }
            let g = p.name.to_lowercase();
            match index.get(&g) {
                None => {
                    index.insert(g, rows.len());
                    rows.push(fresh);
                }
                Some(&i) => {
                    let r = &mut rows[i];
                    r.count += 1;
                    r.pid = None;
                    r.parent_pid = None;
                    r.cpu += cpu;
                    r.gpu = (r.gpu + fresh.gpu).min(100.0);
                    r.io += fresh.io;
                    r.private_ws += p.private_ws;
                    r.working_set += p.working_set;
                    r.commit += p.commit;
                    r.threads += p.threads;
                    r.handles += p.handles;
                    r.hidden |= fresh.hidden;
                    r.kind = r.kind.min(kind);
                    if r.status.is_empty() {
                        r.status = fresh.status;
                    }
                    if r.window.is_empty() {
                        r.window = fresh.window;
                    }
                    if r.user != fresh.user {
                        r.user = "(several)".into();
                    }
                    if safe < r.safety {
                        r.safety = safe;
                        r.safety_why = safe_why;
                    }
                    if r.session != Some(p.session) {
                        r.session = None;
                    }
                    if r.path.is_none() {
                        r.path = fresh.path;
                    }
                }
            }
        }

        let sort = self.sort;
        rows.sort_by(|a, b| {
            use std::cmp::Ordering;
            let s = |x: &str, y: &str| x.to_lowercase().cmp(&y.to_lowercase());
            let o = match sort {
                Col::Name => s(&a.name, &b.name),
                Col::Description => s(&a.description, &b.description),
                Col::Pid => if self.group { a.count.cmp(&b.count) } else { a.pid.cmp(&b.pid) },
                Col::Status => a.status.cmp(b.status),
                Col::Kind => a.kind.cmp(&b.kind),
                Col::Safety => a.safety.cmp(&b.safety),
                Col::Cpu => a.cpu.partial_cmp(&b.cpu).unwrap_or(Ordering::Equal),
                Col::Gpu => a.gpu.partial_cmp(&b.gpu).unwrap_or(Ordering::Equal),
                Col::Disk => a.io.partial_cmp(&b.io).unwrap_or(Ordering::Equal),
                Col::Private => a.private_ws.cmp(&b.private_ws),
                Col::WorkingSet => a.working_set.cmp(&b.working_set),
                Col::Commit => a.commit.cmp(&b.commit),
                Col::Threads => a.threads.cmp(&b.threads),
                Col::Handles => a.handles.cmp(&b.handles),
                Col::User => s(&a.user, &b.user),
                Col::Publisher => s(&a.company, &b.company),
                Col::Window => s(&a.window, &b.window),
                Col::Path => s(a.path.as_deref().unwrap_or(""), b.path.as_deref().unwrap_or("")),
            };
            if self.desc { o.reverse() } else { o }
        });
        rows
    }

    fn row_id(r: &Row) -> String {
        match r.pid {
            Some(pid) => format!("{pid}"),
            None => format!("group:{}", r.name.to_lowercase()),
        }
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    // -------------------------------------------------------- UI parts ---

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("RamScope").strong());
            ui.add_space(8.0);
            for (t, label, _) in Tab::ALL {
                ui.selectable_value(&mut self.tab, t, RichText::new(label).size(15.0));
            }
            ui.add_space(8.0);
            ui.label(
                RichText::new(format!(
                    "{} processes · {} threads · {} handles",
                    self.procs.len(),
                    self.mem.threads,
                    self.mem.handles
                ))
                .weak(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                self.options_menu(ui);
                if ui.button("▶ Run new task").clicked() {
                    self.run_open = true;
                }
                self.optimize_menu(ui);
                ui.separator();
                if self.admin {
                    ui.label(RichText::new("Running as admin").color(Color32::from_rgb(130, 210, 140)));
                } else if ui
                    .button("Restart as admin")
                    .on_hover_text("Lets you see more file paths and end more processes. Shows a Windows permission prompt.")
                    .clicked()
                {
                    if sys::relaunch_as_admin() {
                        ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.set_status("Admin restart was cancelled.");
                    }
                }
            });
        });
        if self.tab != Tab::Processes {
            return;
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text("Search name, PID or path…")
                    .desired_width(240.0),
            );
            ui.separator();
            for (f, label) in [
                (Filter::All, "All"),
                (Filter::Hidden, "Hidden from Task Manager"),
                (Filter::Core, "Windows core"),
                (Filter::Services, "Background services"),
                (Filter::Apps, "Apps"),
            ] {
                ui.selectable_value(&mut self.filter, f, label);
            }
            ui.separator();
            ui.checkbox(&mut self.group, "Group by name")
                .on_hover_text("Adds up every copy of the same program (e.g. 80 svchost.exe or 30 chrome.exe).");
            ui.separator();
            let pause_label = if self.paused { "▶ Resume" } else { "⏸ Pause" };
            if ui.button(pause_label).clicked() {
                self.paused = !self.paused;
            }
            ui.add(egui::Slider::new(&mut self.interval_s, 0.5..=5.0).suffix(" s").text("refresh"));
        });
    }

    fn memory_panel(&mut self, ui: &mut egui::Ui) {
        let m = &self.mem;
        let programs: u64 = self.procs.iter().map(|p| p.private_ws).sum();
        let in_use = m.usable_total.saturating_sub(m.available);
        let programs = programs.min(in_use);
        let nonpaged = m.kernel_nonpaged.min(in_use - programs);
        let other = in_use - programs - nonpaged;
        let hw = m.installed.saturating_sub(m.usable_total);

        let segs: [(&str, u64, Color32, &str); 5] = [
            ("Programs (private RAM)", programs, Color32::from_rgb(90, 150, 240),
             "RAM used only by one process. This is the sum of the \"Private RAM\" column below, hidden processes included."),
            ("Kernel non-paged pool", nonpaged, Color32::from_rgb(230, 110, 110),
             "Memory the Windows kernel and drivers must keep in RAM at all times. Over ~1 GB often means a leaky driver."),
            ("Drivers, shared DLLs & paged kernel", other, Color32::from_rgb(240, 170, 80),
             "Used RAM that no single process owns: driver code, DLLs and files shared between programs, the paged kernel pool, and GPU-shared memory. No task manager lists it per process."),
            ("Available", m.available, Color32::from_rgb(70, 75, 85),
             "Free RAM plus standby cache. Windows hands it to programs the moment they ask."),
            ("Reserved by hardware", hw, Color32::from_rgb(150, 150, 150),
             "Installed RAM that Windows can't use at all. Usually taken by built-in graphics or firmware."),
        ];

        ui.horizontal(|ui| {
            ui.label(RichText::new("Where your RAM went").strong());
            ui.label(
                RichText::new(format!(
                    "{} used of {} installed · commit {} / {}",
                    fmt_bytes(in_use),
                    fmt_bytes(m.installed),
                    fmt_bytes(m.commit_total),
                    fmt_bytes(m.commit_limit)
                ))
                .weak(),
            );
        });

        // Stacked bar
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, 22.0), Sense::hover());
        let painter = ui.painter_at(rect);
        let total = m.installed.max(1) as f32;
        let mut x = rect.left();
        let mut hovered: Option<usize> = None;
        for (i, (_, bytes, color, _)) in segs.iter().enumerate() {
            let w = rect.width() * (*bytes as f32 / total);
            let r = egui::Rect::from_min_size(egui::pos2(x, rect.top()), egui::vec2(w, rect.height()));
            painter.rect_filled(r, 0.0, *color);
            if let Some(pos) = resp.hover_pos() {
                if r.contains(pos) {
                    hovered = Some(i);
                }
            }
            x += w;
        }
        painter.rect_stroke(rect, 3.0, Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color), egui::StrokeKind::Inside);
        if let Some(i) = hovered {
            resp.on_hover_text(format!("{}: {}\n\n{}", segs[i].0, fmt_bytes(segs[i].1), segs[i].3));
        }

        ui.horizontal_wrapped(|ui| {
            for (label, bytes, color, tip) in segs.iter() {
                if *bytes == 0 {
                    continue;
                }
                let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), Sense::hover());
                ui.painter().rect_filled(r, 2.0, *color);
                ui.label(format!("{label} {}", fmt_bytes(*bytes))).on_hover_text(*tip);
                ui.add_space(10.0);
            }
        });

        // The biggest RAM users that the regular Task Manager tab doesn't show.
        let mut hidden: Vec<&Proc> = self.procs.iter().filter(|p| hidden_from_task_manager(p)).collect();
        hidden.sort_by(|a, b| b.private_ws.cmp(&a.private_ws));
        let parts: Vec<String> = hidden
            .iter()
            .filter(|p| p.private_ws > 1 << 20)
            .take(5)
            .map(|p| format!("{} {}", p.name, fmt_bytes(p.private_ws)))
            .collect();
        if !parts.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Hidden from Task Manager:").color(Color32::from_rgb(240, 170, 80)));
                ui.label(parts.join("  ·  "));
            });
        }
    }

    fn table(&mut self, ui: &mut egui::Ui, rows: &[Row]) {
        let mut clicked: Option<String> = None;
        let mut actions: Vec<Action> = Vec::new();
        let mut new_sort: Option<Col> = None;
        let mut toggle_col: Option<Col> = None;
        let sort = self.sort;
        let desc = self.desc;
        let selected = self.selected.clone();
        let grouped = self.group;
        let max_private = rows.iter().map(|r| r.private_ws).max().unwrap_or(1).max(1);
        let cols: Vec<Col> = Col::ALL.iter().copied().filter(|c| self.settings.cols.contains(c)).collect();
        let shown = self.settings.cols.clone();
        let svc_pids: HashSet<u32> = self.services.pids();

        let right = |ui: &mut egui::Ui, text: RichText| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(text);
            });
        };
        let col_menu = |ui: &mut egui::Ui, out: &mut Option<Col>| {
            ui.label(RichText::new("Show columns").strong());
            for c in Col::ALL {
                if c == Col::Name {
                    continue;
                }
                let mut on = shown.contains(&c);
                if ui.checkbox(&mut on, c.title(false)).changed() {
                    *out = Some(c);
                }
            }
        };

        let mut tb = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center));
        for (i, c) in cols.iter().enumerate() {
            tb = tb.column(if i + 1 == cols.len() {
                Column::remainder().at_least(c.width().min(150.0)).clip(true)
            } else {
                Column::initial(c.width()).at_least(40.0).clip(true)
            });
        }

        tb.header(24.0, |mut h| {
            for c in &cols {
                let (_, resp) = h.col(|ui| {
                    let arrow = if sort == *c { if desc { " ⏷" } else { " ⏶" } } else { "" };
                    if ui
                        .add(egui::Button::new(RichText::new(format!("{}{arrow}", c.title(grouped))).strong()).frame(false))
                        .clicked()
                    {
                        new_sort = Some(*c);
                    }
                });
                let resp = match c.tip() {
                    Some(t) => resp.on_hover_text(t),
                    None => resp,
                };
                resp.context_menu(|ui| col_menu(ui, &mut toggle_col));
            }
        })
        .body(|body| {
            body.rows(22.0, rows.len(), |mut row| {
                let r = &rows[row.index()];
                let id = Self::row_id(r);
                row.set_selected(selected.as_deref() == Some(id.as_str()));
                for c in &cols {
                    row.col(|ui| match c {
                        Col::Name => {
                            if r.hidden {
                                ui.label(RichText::new("HIDDEN").small().color(Color32::from_rgb(240, 170, 80)))
                                    .on_hover_text("Task Manager's normal Processes tab doesn't show this one.");
                            }
                            let resp = ui.label(&r.name);
                            if let Some(t) = tip_for(&r.name) {
                                resp.on_hover_text(t);
                            }
                        }
                        Col::Description => {
                            ui.label(&r.description);
                        }
                        Col::Pid => {
                            let t = if grouped { format!("×{}", r.count) } else { r.pid.map(|p| p.to_string()).unwrap_or_default() };
                            right(ui, RichText::new(t).monospace());
                        }
                        Col::Status => {
                            let c = match r.status {
                                "Not responding" => Color32::from_rgb(240, 100, 100),
                                _ => Color32::from_rgb(120, 170, 255),
                            };
                            ui.label(RichText::new(r.status).color(c));
                        }
                        Col::Kind => {
                            ui.label(RichText::new(r.kind.label()).color(r.kind.color()));
                        }
                        Col::Safety => {
                            ui.label(RichText::new(format!("● {}", r.safety.label())).color(r.safety.color()))
                                .on_hover_text(r.safety_why);
                        }
                        Col::Cpu => {
                            let c = if r.cpu >= 20.0 { Color32::from_rgb(240, 120, 100) } else { ui.visuals().text_color() };
                            right(ui, RichText::new(format!("{:.1}%", r.cpu)).monospace().color(c));
                        }
                        Col::Gpu => {
                            let c = if r.gpu >= 20.0 { Color32::from_rgb(240, 120, 100) } else { ui.visuals().text_color() };
                            right(ui, RichText::new(format!("{:.0}%", r.gpu)).monospace().color(c));
                        }
                        Col::Private => {
                            let rect = ui.max_rect();
                            let frac = r.private_ws as f32 / max_private as f32;
                            let bar = egui::Rect::from_min_size(
                                rect.left_top() + egui::vec2(0.0, 3.0),
                                egui::vec2(rect.width() * frac, rect.height() - 6.0),
                            );
                            ui.painter().rect_filled(bar, 2.0, Color32::from_rgba_unmultiplied(90, 150, 240, 60));
                            let c = if r.private_ws >= 1 << 30 {
                                Color32::from_rgb(240, 120, 100)
                            } else if r.private_ws >= 300 << 20 {
                                Color32::from_rgb(240, 180, 90)
                            } else {
                                ui.visuals().text_color()
                            };
                            right(ui, RichText::new(fmt_bytes(r.private_ws)).monospace().color(c));
                        }
                        Col::Disk => {
                            let mb = r.io / (1024.0 * 1024.0);
                            let c = if mb >= 20.0 { Color32::from_rgb(240, 180, 90) } else { ui.visuals().text_color() };
                            right(ui, RichText::new(format!("{mb:.1} MB/s")).monospace().color(c));
                        }
                        Col::WorkingSet => right(ui, RichText::new(fmt_bytes(r.working_set)).monospace()),
                        Col::Commit => right(ui, RichText::new(fmt_bytes(r.commit)).monospace()),
                        Col::Threads => right(ui, RichText::new(r.threads.to_string()).monospace()),
                        Col::Handles => right(ui, RichText::new(r.handles.to_string()).monospace()),
                        Col::User => {
                            ui.label(&r.user);
                        }
                        Col::Publisher => {
                            ui.label(RichText::new(&r.company).weak());
                        }
                        Col::Window => {
                            ui.label(&r.window);
                        }
                        Col::Path => {
                            ui.label(RichText::new(r.path.clone().unwrap_or_else(|| "—".into())).weak());
                        }
                    });
                }

                let resp = row.response();
                if resp.clicked() {
                    clicked = Some(id.clone());
                }
                resp.context_menu(|ui| {
                    let Some(pid) = r.pid else {
                        ui.label(RichText::new("Turn off \"Group by name\" to act on one process.").weak());
                        if let Some(p) = &r.path {
                            if ui.button("Open file location").clicked() {
                                sys::show_in_explorer(p);
                                ui.close();
                            }
                        }
                        return;
                    };
                    let name = r.name.clone();
                    let never = r.safety == Safety::Never;
                    if !r.window.is_empty()
                        && ui.button("End task").on_hover_text("Close it politely, like clicking its X, so it can save.").clicked()
                    {
                        actions.push(Action::EndTask(pid, name.clone()));
                        ui.close();
                    }
                    if ui.button("End process…").clicked() {
                        actions.push(Action::Kill(KillRequest { pid, name: name.clone(), safety: r.safety, why: r.safety_why, tree: false }));
                        ui.close();
                    }
                    if ui.button("End process tree…").on_hover_text("End it and everything it started.").clicked() {
                        actions.push(Action::Kill(KillRequest { pid, name: name.clone(), safety: r.safety, why: r.safety_why, tree: true }));
                        ui.close();
                    }
                    if name.eq_ignore_ascii_case("explorer.exe") && ui.button("Restart").on_hover_text("Restart the taskbar and desktop.").clicked() {
                        actions.push(Action::RestartExplorer);
                        ui.close();
                    }
                    ui.separator();
                    ui.add_enabled_ui(!never, |ui| {
                        if r.status == "Suspended" {
                            if ui.button("Resume").clicked() {
                                actions.push(Action::Resume(pid, name.clone()));
                                ui.close();
                            }
                        } else if ui.button("Suspend").on_hover_text("Freeze it in place (it keeps its RAM). Resume brings it back exactly where it was.").clicked() {
                            actions.push(Action::Suspend(pid, name.clone()));
                            ui.close();
                        }
                        let eco = winx::efficiency_mode(pid).unwrap_or(false);
                        let mut on = eco;
                        if ui
                            .checkbox(&mut on, "Efficiency mode")
                            .on_hover_text("Low priority + power saving, like Task Manager's leaf icon.")
                            .changed()
                        {
                            actions.push(Action::Eco(pid, name.clone(), on));
                            ui.close();
                        }
                        ui.menu_button("Set priority", |ui| {
                            let cur = winx::get_priority(pid);
                            for (label, class) in winx::PRIORITIES {
                                if ui.radio(cur == Some(class), label).clicked() {
                                    actions.push(Action::Priority(pid, name.clone(), class));
                                    ui.close();
                                }
                            }
                        });
                        if ui.button("Set affinity…").on_hover_text("Choose which CPU cores it may use.").clicked() {
                            actions.push(Action::Affinity(pid, name.clone()));
                            ui.close();
                        }
                        if ui.button("Trim RAM").on_hover_text("Push its idle memory out of RAM. It reloads only what it actually uses.").clicked() {
                            actions.push(Action::Trim(pid, name.clone()));
                            ui.close();
                        }
                    });
                    if svc_pids.contains(&pid) && ui.button("Go to service(s)").clicked() {
                        actions.push(Action::GoServices(pid));
                        ui.close();
                    }
                    ui.separator();
                    if let Some(p) = &r.path {
                        if ui.button("Open file location").clicked() {
                            sys::show_in_explorer(p);
                            ui.close();
                        }
                        if ui.button("Properties").clicked() {
                            actions.push(Action::Properties(p.clone()));
                            ui.close();
                        }
                    }
                    if ui.button("Search online").clicked() {
                        actions.push(Action::Search(name.clone(), r.description.clone()));
                        ui.close();
                    }
                    if let Some(p) = &r.path {
                        if ui.button("Copy path").clicked() {
                            ui.ctx().copy_text(p.clone());
                            actions.push(Action::Status("Path copied.".into()));
                            ui.close();
                        }
                    }
                    if ui.button("Copy name").clicked() {
                        ui.ctx().copy_text(name.clone());
                        ui.close();
                    }
                });
            });
        });

        if let Some(c) = new_sort {
            if self.sort == c {
                self.desc = !self.desc;
            } else {
                self.sort = c;
                self.desc = c.numeric() || c == Col::Status;
            }
        }
        if let Some(c) = toggle_col {
            if !self.settings.cols.remove(&c) {
                self.settings.cols.insert(c);
            }
            save_settings(&self.settings);
        }
        if let Some(c) = clicked {
            self.selected = Some(c);
        }
        for a in actions {
            self.run_action(a);
        }
    }

    fn run_action(&mut self, a: Action) {
        let report = |r: Result<(), String>, ok: String, what: &str| match r {
            Ok(()) => ok,
            Err(e) => format!("Couldn't {what}: {e}"),
        };
        let msg = match a {
            Action::EndTask(pid, name) => {
                if sys::close_windows(pid) {
                    format!("Asked {name} to close.")
                } else {
                    format!("{name} has no window to close. Use End process instead.")
                }
            }
            Action::Kill(k) => {
                self.kill = Some(k);
                return;
            }
            Action::RestartExplorer => {
                winx::restart_explorer();
                "Restarting Windows Explorer (taskbar and desktop)…".into()
            }
            Action::Suspend(pid, name) => report(winx::suspend(pid), format!("Suspended {name}."), &format!("suspend {name}")),
            Action::Resume(pid, name) => report(winx::resume(pid), format!("Resumed {name}."), &format!("resume {name}")),
            Action::Eco(pid, name, on) => report(
                winx::set_efficiency_mode(pid, on),
                format!("Efficiency mode {} for {name}.", if on { "on" } else { "off" }),
                "change efficiency mode",
            ),
            Action::Priority(pid, name, class) => report(
                winx::set_priority(pid, class),
                format!("{name} priority: {}.", winx::priority_name(class)),
                "change priority",
            ),
            Action::Affinity(pid, name) => match winx::get_affinity(pid) {
                Some((mask, all)) => {
                    self.affinity = Some(AffinityEdit { pid, name, mask, all });
                    return;
                }
                None => format!("Can't read {name}'s CPU affinity (try Restart as admin)."),
            },
            Action::Trim(pid, name) => report(sys::trim_process(pid), format!("Trimmed {name}."), &format!("trim {name}")),
            Action::GoServices(pid) => {
                self.tab = Tab::Services;
                self.services.search = pid.to_string();
                return;
            }
            Action::Properties(p) => {
                winx::show_properties(&p);
                return;
            }
            Action::Search(n, d) => {
                winx::search_online(&n, &d);
                return;
            }
            Action::Status(s) => s,
        };
        self.set_status(msg);
        self.refresh();
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui, rows: &[Row]) {
        ui.horizontal(|ui| {
            let sel = self
                .selected
                .as_ref()
                .and_then(|id| rows.iter().find(|r| &Self::row_id(r) == id));
            match sel {
                Some(r) => {
                    ui.label(RichText::new(&r.name).strong());
                    if let Some(pid) = r.pid {
                        ui.label(format!("PID {pid}"));
                        if let Some(pp) = r.parent_pid {
                            let parent = self
                                .procs
                                .iter()
                                .find(|p| p.pid == pp)
                                .map(|p| p.name.as_str())
                                .unwrap_or("exited");
                            ui.label(RichText::new(format!("started by {parent} ({pp})")).weak());
                        }
                    } else {
                        ui.label(format!("{} copies", r.count));
                    }
                    if let Some(s) = r.session {
                        ui.label(RichText::new(format!("session {s}")).weak());
                    }
                    if let Some(pid) = r.pid {
                        if ui.button("End process…").clicked() {
                            self.kill = Some(KillRequest { pid, name: r.name.clone(), safety: r.safety, why: r.safety_why, tree: false });
                        }
                    }
                }
                None => {
                    ui.label(RichText::new("Click a row to select it. Right-click for options. Click a column header to sort.").weak());
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some((msg, t)) = &self.status {
                    if t.elapsed() < Duration::from_secs(12) {
                        ui.label(RichText::new(msg).color(Color32::from_rgb(240, 180, 90)));
                    }
                }
            });
        });
    }

    fn optimize_menu(&mut self, ui: &mut egui::Ui) {
        let mut undo = false;
        if let Some(a) = &self.applied {
            undo = ui.button("Undo").on_hover_text("Put priorities and the power plan back the way they were.").clicked();
            ui.label(RichText::new(format!("Mode: {}", a.mode.label())).color(Color32::from_rgb(130, 210, 140)));
        }
        if undo {
            if let Some(a) = self.applied.take() {
                let msg = optimize::undo(&a);
                self.set_status(msg);
            }
        }
        let mut pick = None;
        ui.menu_button(RichText::new("⚡ Optimize").strong(), |ui| {
            for m in [optimize::Mode::Gaming, optimize::Mode::Work, optimize::Mode::Cad] {
                if ui.button(format!("For {}", m.label())).clicked() {
                    pick = Some(m);
                    ui.close();
                }
            }
        });
        if let Some(m) = pick {
            self.refresh();
            let paths: HashMap<u32, String> = self
                .paths
                .iter()
                .filter_map(|((pid, _), p)| p.clone().map(|p| (*pid, p)))
                .collect();
            self.plan = Some(optimize::build_plan(m, &self.procs, &paths));
        }
    }

    fn optimize_dialog(&mut self, ctx: &egui::Context) {
        let Some(plan) = &mut self.plan else { return };
        match optimize::dialog(ctx, plan) {
            Some(true) => {
                // Undo the previous mode first so the "previous power plan" is the real original.
                if let Some(a) = self.applied.take() {
                    optimize::undo(&a);
                }
                let (applied, msg) = optimize::apply(plan);
                self.applied = Some(applied);
                self.plan = None;
                self.set_status(msg);
                self.refresh();
            }
            Some(false) => self.plan = None,
            None => {}
        }
    }

    fn options_menu(&mut self, ui: &mut egui::Ui) {
        ui.menu_button("⚙ Options", |ui| {
            // Read the real state each time (the admin helper may have just changed it).
            self.replace_tm = winx::replaces_task_manager();
            let mut v = self.replace_tm;
            if ui
                .checkbox(&mut v, "Ctrl+Shift+Esc opens RamScope")
                .on_hover_text("Replaces Windows Task Manager, the same way Microsoft's Process Explorer does. Asks for admin once. Untick to get the normal Task Manager back.")
                .changed()
            {
                match winx::set_replace_task_manager_elevated(v) {
                    Ok(()) => self.set_status(if v {
                        "Done: Ctrl+Shift+Esc now opens RamScope. (Keep RamScope in this folder, or turn this off before moving it.)"
                    } else {
                        "Done: Ctrl+Shift+Esc opens the normal Task Manager again."
                    }),
                    Err(e) => self.set_status(format!("Couldn't change it: {e}")),
                }
            }
            let mut a = self.autostart;
            if ui.checkbox(&mut a, "Start with Windows (minimized)").on_hover_text("So the Health log is always recording.").changed() {
                match winx::set_start_with_windows(a) {
                    Ok(()) => self.autostart = a,
                    Err(e) => self.set_status(format!("Couldn't change it: {e}")),
                }
            }
            let mut top = self.settings.always_on_top;
            if ui.checkbox(&mut top, "Always on top").changed() {
                self.settings.always_on_top = top;
                save_settings(&self.settings);
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::WindowLevel(if top {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }));
            }
            ui.menu_button("Open on this tab", |ui| {
                for (t, label, _) in Tab::ALL {
                    if ui.radio(self.settings.default_tab == t, label).clicked() {
                        self.settings.default_tab = t;
                        save_settings(&self.settings);
                        ui.close();
                    }
                }
            });
            ui.separator();
            if ui.button("Open Resource Monitor").clicked() {
                let _ = winx::run_task("resmon.exe", false);
                ui.close();
            }
        });
    }

    fn run_dialog(&mut self, ctx: &egui::Context) {
        if !self.run_open {
            return;
        }
        let mut open = true;
        let mut go = false;
        egui::Window::new("Run new task")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Type the name of a program, folder, document or website.");
                let r = ui.add(egui::TextEdit::singleline(&mut self.run_text).hint_text("e.g. notepad, cmd, msconfig, https://…").desired_width(360.0));
                r.request_focus();
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go = true;
                }
                ui.checkbox(&mut self.run_admin, "Create this task with administrative privileges");
                ui.horizontal(|ui| {
                    if ui.button("Run").clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        self.run_open = false;
                    }
                });
            });
        if go {
            match winx::run_task(&self.run_text, self.run_admin) {
                Ok(()) => {
                    self.set_status(format!("Started {}.", self.run_text.trim()));
                    self.run_open = false;
                }
                Err(e) => self.set_status(e),
            }
        }
        if !open {
            self.run_open = false;
        }
    }

    fn affinity_dialog(&mut self, ctx: &egui::Context) {
        let Some(edit) = &mut self.affinity else { return };
        let mut done: Option<bool> = None;
        egui::Window::new(format!("CPU affinity: {}", edit.name))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label("Which processors is this program allowed to run on?");
                let mut all = edit.mask & edit.all == edit.all;
                if ui.checkbox(&mut all, "<All processors>").changed() {
                    edit.mask = if all { edit.all } else { 0 };
                }
                ui.horizontal_wrapped(|ui| {
                    for bit in 0..usize::BITS as usize {
                        if edit.all & (1 << bit) == 0 {
                            continue;
                        }
                        let mut on = edit.mask & (1 << bit) != 0;
                        if ui.checkbox(&mut on, format!("CPU {bit}")).changed() {
                            if on { edit.mask |= 1 << bit } else { edit.mask &= !(1 << bit) }
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        done = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        done = Some(false);
                    }
                });
            });
        match done {
            Some(true) => {
                let (pid, mask, name) = (edit.pid, edit.mask, edit.name.clone());
                self.affinity = None;
                match winx::set_affinity(pid, mask) {
                    Ok(()) => self.set_status(format!("{name} now uses {} CPU(s).", mask.count_ones())),
                    Err(e) => self.set_status(format!("Couldn't set affinity: {e}")),
                }
            }
            Some(false) => self.affinity = None,
            None => {}
        }
    }

    fn status_line(&self, ui: &mut egui::Ui) {
        if let Some((msg, t)) = &self.status {
            if t.elapsed() < Duration::from_secs(12) {
                ui.label(RichText::new(msg).color(Color32::from_rgb(240, 180, 90)));
            }
        }
    }

    fn kill_dialog(&mut self, ctx: &egui::Context) {
        let Some(req) = &self.kill else { return };
        let (pid, name, safe, why, tree) = (req.pid, req.name.clone(), req.safety, req.why, req.tree);
        let kids = if tree {
            let n = self.procs.iter().filter(|p| p.parent_pid == pid && p.pid != pid).count();
            format!(" and everything it started ({n} direct child process{})", if n == 1 { "" } else { "es" })
        } else {
            String::new()
        };
        let mut close = false;
        let mut result: Option<Result<(), String>> = None;
        egui::Window::new(if tree { "End process tree?" } else { "End process?" })
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("{name}  (PID {pid}){kids}")).strong());
                ui.add_space(6.0);
                ui.label(RichText::new(format!("● {}", safe.label())).strong().color(safe.color()));
                if safe == Safety::Never {
                    ui.label(RichText::new(why).color(Color32::from_rgb(240, 120, 100)));
                    ui.add_space(6.0);
                    if ui.button("OK").clicked() {
                        close = true;
                    }
                } else {
                    ui.label(RichText::new(why).color(safe.color()));
                    if safe == Safety::Safe {
                        ui.label(RichText::new("Tip: closing it from its own window lets it save first.").weak());
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let label = if tree { "End process tree" } else { "End process" };
                        if ui.button(RichText::new(label).color(Color32::from_rgb(240, 120, 100))).clicked() {
                            result = Some(if tree {
                                let (n, err) = winx::kill_tree(pid, &self.procs);
                                match err {
                                    Some(e) if n == 0 => Err(e),
                                    _ => Ok(()),
                                }
                            } else {
                                sys::kill(pid)
                            });
                            close = true;
                        }
                        if ui.button("Cancel").clicked() {
                            close = true;
                        }
                    });
                }
            });
        if let Some(r) = result {
            match r {
                Ok(()) => self.set_status(format!("Ended {name}.")),
                Err(e) => self.set_status(format!("Couldn't end {name}: {e}")),
            }
            self.refresh();
        }
        if close {
            self.kill = None;
        }
    }
}

impl eframe::App for RamScope {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let ctx = &ctx;
        // Stay light: when minimized, skip all work and wake up rarely.
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        if minimized {
            ctx.request_repaint_after(Duration::from_secs(2));
            return;
        }
        if self.first_frame {
            self.first_frame = false;
            if self.start_minimized {
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            if self.settings.always_on_top {
                ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            }
        }
        let needs_procs = matches!(self.tab, Tab::Processes | Tab::Startup) || self.show_cache;
        if needs_procs && !self.paused && self.last_sample.elapsed().as_secs_f32() >= self.interval_s {
            self.refresh();
            if self.tab == Tab::Processes && self.services.stale(10) {
                self.services.refresh_light();
            }
        }
        ctx.request_repaint_after(Duration::from_millis(if self.tab == Tab::Health { 1000 } else { 250 }));

        if !self.paused {
            self.snap = self.monitor.snapshot();
        }
        let rows = self.rows();

        egui::Panel::top("top").show(ui, |ui| {
            ui.add_space(6.0);
            self.top_bar(ui);
            ui.add_space(6.0);
        });
        if self.tab == Tab::Processes {
            egui::Panel::top("mem").show(ui, |ui| {
                ui.add_space(6.0);
                self.memory_panel(ui);
                ui.add_space(6.0);
            });
            egui::Panel::bottom("bottom").show(ui, |ui| {
                ui.add_space(4.0);
                self.bottom_bar(ui, &rows);
                ui.add_space(4.0);
            });
            egui::CentralPanel::default().show(ui, |ui| {
                self.table(ui, &rows);
            });
        } else {
            egui::Panel::bottom("status").show(ui, |ui| {
                ui.add_space(2.0);
                self.status_line(ui);
                ui.add_space(2.0);
            });
            match self.tab {
                Tab::Performance => {
                    let procs = self.procs.len();
                    egui::CentralPanel::default().show(ui, |ui| {
                        perf_ui::show(ui, &self.snap, &mut self.perf_sel, procs, &mut self.show_cache);
                    });
                }
                Tab::Startup => {
                    let admin = self.admin;
                    let mut msg = None;
                    egui::CentralPanel::default().show(ui, |ui| {
                        msg = startup_ui::show(ui, &mut self.startup, &self.procs, &self.paths, admin);
                    });
                    if let Some(m) = msg {
                        self.set_status(m);
                    }
                }
                Tab::Services => {
                    let admin = self.admin;
                    let mut outs = Vec::new();
                    egui::CentralPanel::default().show(ui, |ui| {
                        outs = services_ui::show(ui, &mut self.services, admin);
                    });
                    for o in outs {
                        match o {
                            services_ui::Out::Status(m) => self.set_status(m),
                            services_ui::Out::GoProcess(pid) => {
                                self.tab = Tab::Processes;
                                self.search = pid.to_string();
                                self.selected = Some(pid.to_string());
                            }
                        }
                    }
                }
                _ => {
                    egui::CentralPanel::default().show(ui, |ui| {
                        health_ui::show(ui, &mut self.health_hidden, &mut self.health_sel);
                    });
                }
            }
        }
        if self.show_cache {
            if let Some(m) = cache_ui::window(ctx, &mut self.show_cache, &self.snap, &self.procs, self.admin) {
                self.set_status(m);
            }
        }
        self.kill_dialog(ctx);
        self.optimize_dialog(ctx);
        self.run_dialog(ctx);
        self.affinity_dialog(ctx);
    }
}

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |a: &str| args.iter().any(|x| x.eq_ignore_ascii_case(a));

    // Elevated helper: flip the Ctrl+Shift+Esc setting, then exit.
    if let Some(i) = args.iter().position(|a| a == "--set-taskmgr") {
        let on = args.get(i + 1).map(|v| v == "on").unwrap_or(false);
        let _ = winx::set_replace_task_manager(on);
        return Ok(());
    }
    // Already open? Bring that window forward instead of opening a second one.
    // (When Windows launches us for Ctrl+Shift+Esc, it passes taskmgr.exe's path as an argument: ignored.)
    if !winx::claim_single_instance(has("--relaunch")) {
        return Ok(());
    }
    if sys::is_admin() {
        sys::enable_debug_privilege();
    }
    health::start();
    let start_minimized = has("--minimized");
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(winx::WINDOW_TITLE)
            .with_inner_size([1360.0, 820.0])
            .with_min_inner_size([800.0, 450.0]),
        ..Default::default()
    };
    eframe::run_native("RamScope", options, Box::new(move |_cc| Ok(Box::new(RamScope::new(start_minimized)))))
}
