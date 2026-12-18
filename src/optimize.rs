//! "Optimize for…" modes. Each one builds a plan from what's running right now,
//! shows it to you with checkboxes, and only then does anything. Windows itself
//! is never touched: only the programs on the lists below.

use crate::fmt_bytes;
use crate::sys::{self, Priority, Proc};
use eframe::egui::{self, Align2, Color32, RichText};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Gaming,
    Work,
    Cad,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Gaming => "Gaming",
            Mode::Work => "Work",
            Mode::Cad => "CAD (Fusion / Blender)",
        }
    }
    fn blurb(self) -> &'static str {
        match self {
            Mode::Gaming => "Closes background apps that eat RAM, gives your game high priority, and switches to the High performance power plan. Discord and Steam stay open.",
            Mode::Work => "Closes game launchers and games, and puts the power plan back to Balanced. Your browser, OneDrive and chat apps stay open.",
            Mode::Cad => "Closes games, launchers and RAM-heavy background apps, gives Fusion / Blender high priority, and switches to High performance.",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cat {
    Helper,
    Ai,
    Container,
    Launcher,
    Browser,
    Chat,
    Discord,
    Cad,
    Dev,
    Game,
}

const HELPERS: &[&str] = &[
    "onedrive.exe", "dropbox.exe", "googledrivefs.exe", "creative cloud.exe",
    "adobe desktop service.exe", "ccxprocess.exe", "adobeipcbroker.exe", "coresync.exe",
    "phoneexperiencehost.exe", "widgets.exe", "yourphone.exe", "icloudservices.exe",
    "iclouddrive.exe", "cortana.exe", "copilot.exe",
];
const AI: &[&str] = &[
    "ollama.exe", "ollama app.exe", "ollama_llama_server.exe", "llama-server.exe",
    "lm studio.exe", "gpt4all.exe", "jan.exe",
];
const CONTAINERS: &[&str] = &["docker desktop.exe", "com.docker.backend.exe", "com.docker.build.exe"];
const LAUNCHERS: &[&str] = &[
    "steam.exe", "steamwebhelper.exe", "epicgameslauncher.exe", "epicwebhelper.exe",
    "battle.net.exe", "riotclientservices.exe", "riotclientux.exe", "eadesktop.exe",
    "upc.exe", "ubisoftconnect.exe", "galaxyclient.exe", "xboxpcapp.exe",
    "minecraftlauncher.exe",
];
const BROWSERS: &[&str] = &[
    "chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe", "arc.exe",
];
const CHAT: &[&str] = &[
    "spotify.exe", "slack.exe", "ms-teams.exe", "teams.exe", "outlook.exe", "olk.exe",
    "zoom.exe", "whatsapp.exe",
];
const CAD: &[&str] = &["fusion360.exe", "blender.exe", "sldworks.exe", "freecad.exe", "kicad.exe"];
const DEV: &[&str] = &["code.exe", "devenv.exe", "antigravity.exe", "cursor.exe"];
const GAME_FOLDERS: &[&str] = &[
    "\\steamapps\\common\\", "\\epic games\\", "\\riot games\\", "\\xboxgames\\",
    "\\gog galaxy\\games\\", "\\ea games\\", "\\ubisoft game launcher\\games\\",
    "\\.minecraft\\", "\\minecraft launcher\\",
];

fn cat_of(name: &str, path: Option<&str>) -> Option<Cat> {
    let n = name.to_lowercase();
    let n = n.as_str();
    if n == "discord.exe" {
        return Some(Cat::Discord);
    }
    for (list, cat) in [
        (HELPERS, Cat::Helper),
        (AI, Cat::Ai),
        (CONTAINERS, Cat::Container),
        (LAUNCHERS, Cat::Launcher),
        (BROWSERS, Cat::Browser),
        (CHAT, Cat::Chat),
        (CAD, Cat::Cad),
        (DEV, Cat::Dev),
    ] {
        if list.contains(&n) {
            return Some(cat);
        }
    }
    let p = path?.to_lowercase();
    if GAME_FOLDERS.iter().any(|f| p.contains(f)) && !n.contains("crash") && !n.contains("anticheat") {
        return Some(Cat::Game);
    }
    None
}

fn why(cat: Cat) -> &'static str {
    match cat {
        Cat::Helper => "Cloud sync / background helper. Safe to close; it'll start again next time you sign in.",
        Cat::Ai => "Local AI model server. Models can hold several GB of RAM while loaded.",
        Cat::Container => "Docker. Holds a Linux VM and lots of RAM.",
        Cat::Launcher => "Game launcher. Not needed unless you're playing.",
        Cat::Browser => "Browser. Unchecked by default; it'll ask to close and can restore your tabs.",
        Cat::Chat => "Chat / music app. Unchecked by default.",
        Cat::Discord => "Discord. Unchecked by default.",
        Cat::Cad => "CAD / 3D app. Closes politely so it can ask you to save.",
        Cat::Dev => "Code editor. Closes politely so it can ask you to save.",
        Cat::Game => "A game (found in a game install folder).",
    }
}

enum Decision {
    Keep,
    Close { checked: bool },
    Boost,
}

fn decide(mode: Mode, cat: Cat) -> Decision {
    use Cat::*;
    use Decision::*;
    match (mode, cat) {
        (Mode::Gaming, Helper | Ai | Container) => Close { checked: true },
        (Mode::Gaming, Browser | Chat | Cad | Dev) => Close { checked: false },
        (Mode::Gaming, Launcher | Discord) => Keep,
        (Mode::Gaming, Game) => Boost,

        (Mode::Work, Launcher | Game) => Close { checked: true },
        (Mode::Work, Ai | Discord) => Close { checked: false },
        (Mode::Work, _) => Keep,

        (Mode::Cad, Helper | Ai | Container | Launcher | Game) => Close { checked: true },
        (Mode::Cad, Browser | Chat | Discord | Dev) => Close { checked: false },
        (Mode::Cad, Cad) => Boost,
    }
}

/// Programs that minimize to the tray when you click X. They hold no unsaved
/// work, so they're ended outright instead of being asked nicely.
fn ends_outright(cat: Cat) -> bool {
    matches!(cat, Cat::Helper | Cat::Ai | Cat::Container | Cat::Launcher | Cat::Chat | Cat::Discord)
}

pub struct Item {
    pub name: String,
    pids: Vec<u32>,
    pub ram: u64,
    pub checked: bool,
    why: &'static str,
    outright: bool,
}

pub struct Plan {
    pub mode: Mode,
    pub close: Vec<Item>,
    pub boost: Vec<Item>,
    pub power: bool,
    pub wsl_ram: u64,
    pub wsl: bool,
}

pub struct Applied {
    pub mode: Mode,
    prev_scheme: Option<String>,
    boosted: Vec<u32>,
}

pub fn build_plan(mode: Mode, procs: &[Proc], path_of: &HashMap<u32, String>) -> Plan {
    let me = std::process::id();
    let mut close: Vec<Item> = Vec::new();
    let mut boost: Vec<Item> = Vec::new();
    let mut idx: HashMap<(bool, String), usize> = HashMap::new();
    let mut wsl_ram = 0;

    for p in procs {
        if p.pid == me || p.pid <= 4 {
            continue;
        }
        if p.name.to_lowercase().starts_with("vmmem") {
            wsl_ram += p.private_ws;
            continue;
        }
        let Some(cat) = cat_of(&p.name, path_of.get(&p.pid).map(|s| s.as_str())) else { continue };
        let (is_boost, checked) = match decide(mode, cat) {
            Decision::Keep => continue,
            Decision::Close { checked } => (false, checked),
            Decision::Boost => (true, true),
        };
        let list = if is_boost { &mut boost } else { &mut close };
        let key = (is_boost, p.name.to_lowercase());
        match idx.get(&key) {
            Some(&i) => {
                list[i].pids.push(p.pid);
                list[i].ram += p.private_ws;
            }
            None => {
                idx.insert(key, list.len());
                list.push(Item {
                    name: p.name.clone(),
                    pids: vec![p.pid],
                    ram: p.private_ws,
                    checked,
                    why: why(cat),
                    outright: ends_outright(cat),
                });
            }
        }
    }
    close.sort_by(|a, b| b.checked.cmp(&a.checked).then(b.ram.cmp(&a.ram)));
    boost.sort_by(|a, b| b.ram.cmp(&a.ram));
    Plan { mode, close, boost, power: true, wsl_ram, wsl: wsl_ram > 0 && mode != Mode::Work }
}

pub fn apply(plan: &Plan) -> (Applied, String) {
    let mut closed = 0;
    let mut freed = 0u64;
    for item in plan.close.iter().filter(|i| i.checked) {
        // Ask nicely first (like clicking X) so it can offer to save.
        let mut asked = false;
        if !item.outright {
            for &pid in &item.pids {
                asked |= sys::close_windows(pid);
            }
        }
        if !asked {
            for &pid in &item.pids {
                let _ = sys::kill(pid);
            }
        }
        closed += 1;
        freed += item.ram;
    }

    let mut boosted = Vec::new();
    for item in plan.boost.iter().filter(|i| i.checked) {
        for &pid in &item.pids {
            if sys::set_priority(pid, Priority::High).is_ok() {
                boosted.push(pid);
            }
        }
    }

    let mut prev_scheme = None;
    let mut power_msg = "";
    if plan.power {
        prev_scheme = sys::active_power_scheme();
        let target = if plan.mode == Mode::Work { "SCHEME_BALANCED" } else { "SCHEME_MIN" };
        power_msg = if sys::set_power_scheme(target) {
            if plan.mode == Mode::Work { " Power plan: Balanced." } else { " Power plan: High performance." }
        } else {
            " (This PC doesn't have that power plan, so it was left alone.)"
        };
    }

    if plan.wsl && plan.wsl_ram > 0 {
        sys::wsl_shutdown();
        freed += plan.wsl_ram;
    }

    let mut msg = format!("{} mode on: closed {closed} app(s), about {} freed.", plan.mode.label(), fmt_bytes(freed));
    if !boosted.is_empty() {
        msg += &format!(" Boosted {} process(es) to High priority.", boosted.len());
    }
    msg += power_msg;
    (Applied { mode: plan.mode, prev_scheme, boosted }, msg)
}

pub fn undo(a: &Applied) -> String {
    for &pid in &a.boosted {
        let _ = sys::set_priority(pid, Priority::Normal);
    }
    if let Some(g) = &a.prev_scheme {
        sys::set_power_scheme(g);
    }
    format!("{} mode undone: priorities and power plan restored. Closed apps stay closed; just reopen them.", a.mode.label())
}

/// Shows the plan. Returns Some(true) to apply, Some(false) to cancel.
pub fn dialog(ctx: &egui::Context, plan: &mut Plan) -> Option<bool> {
    let mut answer = None;
    egui::Window::new(format!("Optimize for {}", plan.mode.label()))
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label(plan.mode.blurb());
            ui.label(RichText::new("Nothing that's part of Windows is touched. Uncheck anything you want to keep.").weak());
            ui.add_space(8.0);

            if !plan.boost.is_empty() {
                ui.label(RichText::new("Give high priority to").strong());
                for it in plan.boost.iter_mut() {
                    ui.checkbox(&mut it.checked, format!("{}  ({})", it.name, fmt_bytes(it.ram)))
                        .on_hover_text(it.why);
                }
                ui.add_space(6.0);
            } else if plan.mode != Mode::Work {
                let what = if plan.mode == Mode::Gaming { "game" } else { "Fusion or Blender" };
                ui.label(RichText::new(format!("No {what} is running yet, so nothing gets boosted. Open it first, then run this again.")).weak());
                ui.add_space(6.0);
            }

            ui.label(RichText::new("Close").strong());
            if plan.close.is_empty() && plan.wsl_ram == 0 {
                ui.label(RichText::new("Nothing to close. You're already lean.").weak());
            }
            egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
                for it in plan.close.iter_mut() {
                    let n = if it.pids.len() > 1 { format!(" ×{}", it.pids.len()) } else { String::new() };
                    ui.checkbox(&mut it.checked, format!("{}{n}  ({})", it.name, fmt_bytes(it.ram)))
                        .on_hover_text(it.why);
                }
                if plan.wsl_ram > 0 {
                    ui.checkbox(&mut plan.wsl, format!("Shut down WSL / Docker VM  ({})", fmt_bytes(plan.wsl_ram)))
                        .on_hover_text("Runs `wsl --shutdown`. Anything running inside WSL or Docker stops; it starts again when you next use it.");
                }
            });
            ui.add_space(6.0);
            let power_label = if plan.mode == Mode::Work {
                "Switch power plan to Balanced"
            } else {
                "Switch power plan to High performance"
            };
            ui.checkbox(&mut plan.power, power_label);

            let freeing: u64 = plan.close.iter().filter(|i| i.checked).map(|i| i.ram).sum::<u64>()
                + if plan.wsl { plan.wsl_ram } else { 0 };
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button(RichText::new(format!("Optimize (frees ~{})", fmt_bytes(freeing))).color(Color32::from_rgb(130, 210, 140)))
                    .clicked()
                {
                    answer = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(false);
                }
            });
        });
    answer
}
