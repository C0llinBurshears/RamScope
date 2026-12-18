//! "Where is my cached memory?" window.

use crate::fmt_bytes;
use crate::health::{self, Cat, Sev, AUTO_CLEAR};
use crate::perf::Snapshot;
use crate::sys::{self, CacheCommand, Proc};
use eframe::egui::{self, Color32, RichText, Sense, Stroke, Vec2};
use std::sync::atomic::Ordering;

const CORE: Color32 = Color32::from_rgb(120, 110, 240);
const NORMAL: Color32 = Color32::from_rgb(90, 160, 250);
const RESERVE: Color32 = Color32::from_rgb(120, 200, 230);
const MODIFIED: Color32 = Color32::from_rgb(240, 170, 80);
const FREE: Color32 = Color32::from_rgb(70, 75, 85);

/// Returns a status message when the user did something.
pub fn window(ctx: &egui::Context, open: &mut bool, s: &Snapshot, procs: &[Proc], admin: bool) -> Option<String> {
    let mut msg = None;
    let c = &s.cache;
    egui::Window::new("Where your cached memory is")
        .open(open)
        .default_width(620.0)
        .resizable(true)
        .show(ctx, |ui| {
            ui.label(format!(
                "{} cached. This is data from files and programs Windows kept in RAM after you last used them, so they open instantly next time.",
                fmt_bytes(c.cached())
            ));
            ui.label(
                RichText::new("It isn't \"used up\": the moment any program needs RAM, Windows hands cached memory over instantly. Task Manager's \"Cached\" = standby + modified.")
                    .weak(),
            );
            ui.add_space(8.0);

            // Stacked bar
            let parts = [
                ("Standby, high priority", c.standby_core, CORE, "Windows' own most important files and drivers. Kept the longest."),
                ("Standby, normal", c.standby_normal, NORMAL, "Files and programs you used recently: games you played, apps you closed, browser files, things you opened."),
                ("Standby, low priority", c.standby_reserve, RESERVE, "Things SysMain (Superfetch) loaded ahead of time because it guessed you'd open them soon. Dropped first."),
                ("Modified", c.modified, MODIFIED, "Data programs changed that is waiting to be written to the disk or page file."),
                ("Free", c.free_zero, FREE, "Completely empty RAM."),
            ];
            let total: u64 = parts.iter().map(|p| p.1).sum::<u64>().max(1);
            let w = ui.available_width();
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
            let painter = ui.painter_at(rect);
            let mut x = rect.left();
            let mut hover = None;
            for (i, p) in parts.iter().enumerate() {
                let pw = rect.width() * p.1 as f32 / total as f32;
                let r = egui::Rect::from_min_size(egui::pos2(x, rect.top()), Vec2::new(pw, rect.height()));
                painter.rect_filled(r, 0.0, p.2);
                if resp.hover_pos().map(|h| r.contains(h)).unwrap_or(false) {
                    hover = Some(i);
                }
                x += pw;
            }
            painter.rect_stroke(rect, 3.0, Stroke::new(1.0, Color32::from_gray(90)), egui::StrokeKind::Inside);
            if let Some(i) = hover {
                resp.on_hover_text(format!("{}: {}\n{}", parts[i].0, fmt_bytes(parts[i].1), parts[i].3));
            }
            ui.add_space(6.0);
            egui::Grid::new("cache_parts").num_columns(3).spacing([12.0, 6.0]).show(ui, |g| {
                for (label, bytes, color, why) in parts {
                    g.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(10.0, 10.0), Sense::hover());
                        ui.painter().rect_filled(r, 2.0, color);
                        ui.label(RichText::new(label).strong());
                    });
                    g.label(RichText::new(fmt_bytes(bytes)).monospace());
                    g.label(RichText::new(why).weak());
                    g.end_row();
                }
            });
            ui.label(
                RichText::new(format!(
                    "Separate from the cache: {} of files are open and in active use right now (counted as \"in use\").",
                    fmt_bytes(c.system_cache)
                ))
                .weak(),
            );

            ui.add_space(10.0);
            ui.label(RichText::new("Programs holding the most file data in RAM").strong());
            ui.label(
                RichText::new("Shared DLLs and files each program has loaded. \"Trim\" pushes that program's idle memory out of RAM; it reloads only what it really uses.")
                    .weak(),
            );
            let mut top: Vec<&Proc> = procs.iter().filter(|p| p.pid > 4).collect();
            top.sort_by_key(|p| std::cmp::Reverse(p.working_set.saturating_sub(p.private_ws)));
            egui::Grid::new("cache_procs").num_columns(4).spacing([14.0, 4.0]).striped(true).show(ui, |g| {
                for p in top.into_iter().take(8) {
                    g.label(&p.name);
                    g.label(RichText::new(format!("{} files/DLLs", fmt_bytes(p.working_set.saturating_sub(p.private_ws)))).monospace());
                    g.label(RichText::new(format!("{} own", fmt_bytes(p.private_ws))).monospace().weak());
                    if g.small_button("Trim").clicked() {
                        msg = Some(match sys::trim_process(p.pid) {
                            Ok(()) => format!("Trimmed {}.", p.name),
                            Err(e) => format!("Couldn't trim {}: {e}", p.name),
                        });
                    }
                    g.end_row();
                }
            });
            ui.label(
                RichText::new("Windows doesn't tell normal apps which closed files the standby cache holds. Microsoft's free RAMMap tool can, file by file.")
                    .small()
                    .weak(),
            );

            ui.add_space(10.0);
            ui.label(RichText::new("Change it").strong());
            if !admin {
                ui.label(
                    RichText::new("Clearing the cache needs admin. Click \"Restart as admin\" in the top bar first.")
                        .color(Color32::from_rgb(240, 180, 90)),
                );
            }
            ui.add_enabled_ui(admin, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let run = |cmd: CacheCommand, what: String| match sys::memory_command(cmd) {
                        Ok(()) => {
                            health::log(Cat::Memory, Sev::Info, format!("You cleared {what}"), "");
                            Some(format!("Cleared {what}."))
                        }
                        Err(e) => Some(e),
                    };
                    if ui.button(format!("Clear low-priority ({})", fmt_bytes(c.standby_reserve))).clicked() {
                        msg = run(CacheCommand::PurgeLowPriority, format!("{} of low-priority cache", fmt_bytes(c.standby_reserve)));
                    }
                    if ui.button(format!("Clear all standby ({})", fmt_bytes(c.standby()))).clicked() {
                        msg = run(CacheCommand::PurgeStandby, format!("{} of cached memory", fmt_bytes(c.standby())));
                    }
                    if ui.button(format!("Write modified to disk ({})", fmt_bytes(c.modified))).clicked() {
                        msg = run(CacheCommand::FlushModified, format!("{} of modified memory to disk", fmt_bytes(c.modified)));
                    }
                });
                let mut auto = AUTO_CLEAR.load(Ordering::Relaxed);
                if ui
                    .checkbox(&mut auto, "Auto-clear the cache whenever free RAM drops under 1 GB")
                    .on_hover_text("Same idea as the ISLC tool gamers use: some games stutter when free memory hits zero.")
                    .changed()
                {
                    AUTO_CLEAR.store(auto, Ordering::Relaxed);
                }
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("Clearing doesn't make the PC faster by itself: Windows has to read those files from disk again next time. It mainly helps games that stutter when free memory is near zero.")
                    .small()
                    .weak(),
            );
        });
    msg
}
