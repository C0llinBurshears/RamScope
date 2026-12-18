//! The Health log tab: plain-English findings at the top, then every event.

use crate::health::{self, Cat, Event, Sev};
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use std::collections::HashSet;

fn sev_color(s: Sev) -> Color32 {
    match s {
        Sev::Info => Color32::from_rgb(140, 160, 190),
        Sev::Warn => Color32::from_rgb(240, 180, 90),
        Sev::Bad => Color32::from_rgb(240, 100, 100),
    }
}

/// "YYYY-MM-DD HH:MM:SS" -> seconds (only used to measure gaps between events).
fn secs(t: &str) -> i64 {
    let n = |a: usize, b: usize| t.get(a..b).and_then(|s| s.parse::<i64>().ok()).unwrap_or(0);
    let (y, m, d) = (n(0, 4), n(5, 7), n(8, 10));
    // days from civil (Howard Hinnant's algorithm)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe;
    days * 86400 + n(11, 13) * 3600 + n(14, 16) * 60 + n(17, 19)
}

fn is_wake(e: &Event) -> bool {
    e.cat == Cat::Power && (e.title == "Screen turned on" || e.title.starts_with("PC woke") || e.title.starts_with("PC was asleep"))
}

fn soon_after_wake(e: &Event, wakes: &[i64]) -> bool {
    let t = secs(&e.time);
    wakes.iter().any(|w| t >= *w && t - *w <= 180)
}

struct Finding {
    sev: Sev,
    title: String,
    advice: &'static str,
}

fn findings(evs: &[Event]) -> Vec<Finding> {
    let mut out = Vec::new();
    let wakes: Vec<i64> = evs.iter().filter(|e| is_wake(e)).map(|e| secs(&e.time)).collect();
    let count = |f: &dyn Fn(&Event) -> bool| evs.iter().filter(|e| f(e)).count();
    let s = |n: usize| if n == 1 { "" } else { "s" };

    let gpu: Vec<&Event> = evs
        .iter()
        .filter(|e| e.cat == Cat::Display && e.sev == Sev::Bad)
        .collect();
    let marks: Vec<&Event> = evs.iter().filter(|e| e.cat == Cat::Mark).collect();

    if !gpu.is_empty() {
        let after = gpu.iter().filter(|e| soon_after_wake(e, &wakes)).count();
        let extra = if after > 0 { format!(", {after} of them right after the screen or PC woke up") } else { String::new() };
        out.push(Finding {
            sev: Sev::Bad,
            title: format!("Your graphics driver crashed or hung {} time{}{extra}", gpu.len(), s(gpu.len())),
            advice: "This is the classic cause of scrambled pixels after the screen comes back on. Try, in order: \
                     1) install the newest GPU driver from NVIDIA / AMD / Intel and pick \"clean install\"; \
                     2) Control Panel → Power Options → Change plan settings → Change advanced power settings → PCI Express → Link State Power Management → Off; \
                     3) if the GPU is overclocked, put it back to stock.",
        });
    }

    let marks_after_wake = marks.iter().filter(|e| soon_after_wake(e, &wakes)).count();
    if marks_after_wake > 0 && gpu.is_empty() {
        out.push(Finding {
            sev: Sev::Warn,
            title: format!("{marks_after_wake} of your glitch marks came right after the screen woke up, with no driver crash logged"),
            advice: "That points to the monitor connection waking up badly rather than the graphics card itself. \
                     Try a different cable or port (DisplayPort ↔ HDMI), turn off the monitor's \"deep sleep\" / \"auto input\" setting, \
                     and as a test set Windows to never turn the display off and see if it stops.",
        });
    }

    let dpc = count(&|e| e.cat == Cat::Stutter && e.title.starts_with("Driver latency"));
    if dpc > 0 {
        out.push(Finding {
            sev: Sev::Warn,
            title: format!("Driver latency spiked {dpc} time{}", s(dpc)),
            advice: "A driver hogging the CPU freezes input for a split second, so the mouse skips. \
                     Update Wi-Fi, audio, chipset and GPU drivers. If it only happens on Wi-Fi, the Wi-Fi driver is the usual culprit. \
                     Plug the mouse straight into a USB port on the back of the PC.",
        });
    }

    let drops = count(&|e| e.cat == Cat::Input && (e.title.contains("disconnected") || e.title.starts_with("Device / USB problem")));
    if drops > 0 {
        out.push(Finding {
            sev: Sev::Bad,
            title: format!("Your mouse, keyboard or USB devices dropped out {drops} time{}", s(drops)),
            advice: "A USB dropout makes the mouse freeze or jump. Use a port on the back of the PC (not a hub or the front panel), \
                     try another cable, move a wireless receiver closer, and turn off USB selective suspend \
                     (Power Options → advanced settings → USB settings).",
        });
    }

    let freezes = count(&|e| e.cat == Cat::Stutter && e.title.starts_with("Whole PC froze"));
    if freezes > 0 {
        out.push(Finding {
            sev: Sev::Bad,
            title: format!("The whole PC froze {freezes} time{}", s(freezes)),
            advice: "Look at the events right around each freeze below: a disk at 100%, driver latency or a hardware error at the same time is the likely cause.",
        });
    }

    let whea = count(&|e| e.cat == Cat::Hardware);
    if whea > 0 {
        out.push(Finding {
            sev: Sev::Bad,
            title: format!("Windows logged {whea} hardware error{}", s(whea)),
            advice: "Corrected PCIe errors usually come from the graphics card or SSD slot, or an unstable overclock / XMP memory profile. \
                     They can cause both screen glitches and stutters. Try reseating the GPU and loading BIOS defaults for memory.",
        });
    }

    let mem = count(&|e| e.cat == Cat::Memory && e.sev >= Sev::Warn && !e.title.starts_with("Auto-clear"));
    if mem > 0 {
        out.push(Finding {
            sev: Sev::Warn,
            title: format!("Memory ran tight {mem} time{}", s(mem)),
            advice: "When RAM runs out, Windows swaps to disk and everything stutters. Close RAM-heavy background apps (⚡ Optimize does this).",
        });
    }

    let net = count(&|e| e.cat == Cat::Network && e.sev >= Sev::Warn);
    if net > 0 {
        out.push(Finding {
            sev: Sev::Warn,
            title: format!("Network dropped or had adapter problems {net} time{}", s(net)),
            advice: "Update the Wi-Fi / Ethernet driver, and in Device Manager → the adapter → Power Management, untick \"Allow the computer to turn off this device\".",
        });
    }

    if marks.is_empty() {
        out.push(Finding {
            sev: Sev::Info,
            title: "Tip: press Ctrl+Alt+G the moment anything glitches".into(),
            advice: "It works even if the screen is scrambled. RamScope saves what the PC was doing at that second, \
                     so it can line the glitch up with screen wake-ups, driver crashes and USB dropouts.",
        });
    }
    if out.len() == 1 && marks.is_empty() {
        out.insert(
            0,
            Finding {
                sev: Sev::Info,
                title: "Nothing suspicious found yet".into(),
                advice: "Leave RamScope running (it can sit minimized). Problems show up here as they happen.",
            },
        );
    }
    out
}

pub fn show(ui: &mut egui::Ui, hidden: &mut HashSet<Cat>, selected: &mut Option<String>) {
    let evs = health::events();
    let st = health::status();

    ui.horizontal_wrapped(|ui| {
        if ui
            .button(RichText::new("🚩 I just saw a glitch").strong().color(Color32::from_rgb(240, 120, 100)))
            .clicked()
        {
            health::mark_glitch("button");
        }
        match st.hotkey_ok {
            Some(true) => ui.label("or press Ctrl+Alt+G anytime, even with the window hidden."),
            Some(false) => ui.label(RichText::new("(Ctrl+Alt+G is already used by another app.)").weak()),
            None => ui.label(""),
        };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(p) = &st.path {
                if ui.button("Open log file").on_hover_text(p.display().to_string()).clicked() {
                    crate::sys::show_in_explorer(&p.display().to_string());
                }
            }
            ui.label(RichText::new(format!("Watching since {}. Checks once a second.", &st.started.get(11..16).unwrap_or(""))).weak());
        });
    });
    ui.add_space(6.0);

    egui::CollapsingHeader::new(RichText::new("What RamScope found").strong())
        .default_open(true)
        .show(ui, |ui| {
            for f in findings(&evs) {
                egui::Frame::new()
                    .inner_margin(8.0)
                    .corner_radius(4.0)
                    .stroke(egui::Stroke::new(1.0, sev_color(f.sev).gamma_multiply(0.6)))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&f.title).strong().color(sev_color(f.sev)));
                        ui.label(f.advice);
                    });
                ui.add_space(4.0);
            }
        });
    ui.add_space(6.0);

    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Show:").weak());
        for c in Cat::ALL {
            let n = evs.iter().filter(|e| e.cat == c).count();
            if n == 0 {
                continue;
            }
            let mut on = !hidden.contains(&c);
            if ui.toggle_value(&mut on, format!("{} ({n})", c.label())).changed() {
                if on { hidden.remove(&c) } else { hidden.insert(c) };
            }
        }
    });
    ui.add_space(4.0);

    let rows: Vec<&Event> = evs.iter().rev().filter(|e| !hidden.contains(&e.cat)).collect();
    let key = |e: &Event| format!("{}|{}", e.time, e.title);
    let sel_detail = selected.as_ref().and_then(|k| rows.iter().find(|e| &key(e) == k)).map(|e| (e.title.clone(), e.detail.clone()));

    if let Some((t, d)) = sel_detail {
        egui::Panel::bottom("health_detail").resizable(true).show(ui, |ui| {
            ui.add_space(4.0);
            ui.label(RichText::new(t).strong());
            egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                ui.label(if d.is_empty() { "No extra details.".to_string() } else { d });
            });
            ui.add_space(4.0);
        });
    }

    let mut clicked = None;
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::initial(150.0).at_least(120.0))
        .column(Column::initial(150.0).at_least(100.0))
        .column(Column::remainder().at_least(200.0).clip(true))
        .header(22.0, |mut h| {
            h.col(|ui| {
                ui.strong("Time");
            });
            h.col(|ui| {
                ui.strong("Type");
            });
            h.col(|ui| {
                ui.strong("What happened");
            });
        })
        .body(|body| {
            body.rows(22.0, rows.len(), |mut row| {
                let e = rows[row.index()];
                let k = key(e);
                row.set_selected(selected.as_deref() == Some(k.as_str()));
                row.col(|ui| {
                    ui.label(RichText::new(&e.time).monospace());
                });
                row.col(|ui| {
                    ui.label(RichText::new(format!("● {}", e.cat.label())).color(sev_color(e.sev)));
                });
                row.col(|ui| {
                    let t = if e.from_windows { format!("{}  ·  Windows log", e.title) } else { e.title.clone() };
                    ui.label(t);
                });
                let r = row.response();
                if r.clicked() {
                    clicked = Some(k);
                }
                if !e.detail.is_empty() {
                    r.on_hover_text(&e.detail);
                }
            });
        });
    if let Some(k) = clicked {
        *selected = Some(k);
    }
}
