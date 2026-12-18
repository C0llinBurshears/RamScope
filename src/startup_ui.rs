//! Startup apps tab: what launches when you sign in, with Enable / Disable.

use crate::fmt_bytes;
use crate::sys::Proc;
use crate::winx::{self, StartupItem};
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use std::collections::HashMap;

#[derive(Default)]
pub struct State {
    items: Option<Vec<StartupItem>>,
}

pub fn show(
    ui: &mut egui::Ui,
    st: &mut State,
    procs: &[Proc],
    paths: &HashMap<(u32, i64), Option<String>>,
    admin: bool,
) -> Option<String> {
    let mut msg = None;
    if st.items.is_none() {
        st.items = Some(winx::startup_items());
    }

    // RAM used right now by each running program file.
    let mut running: HashMap<String, (u32, u64)> = HashMap::new();
    for p in procs {
        if let Some(Some(path)) = paths.get(&(p.pid, p.create_time)) {
            let e = running.entry(path.to_lowercase()).or_insert((0, 0));
            e.0 += 1;
            e.1 += p.private_ws;
        }
    }

    ui.horizontal(|ui| {
        ui.label("Programs that start when you sign in. Disabling one just stops it from auto-starting; nothing is deleted.");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.button("Refresh").clicked() {
                st.items = Some(winx::startup_items());
            }
            if !admin {
                ui.label(RichText::new("\"All users\" items need admin to change.").weak());
            }
        });
    });
    ui.add_space(4.0);

    let items = st.items.clone().unwrap_or_default();
    let enabled = items.iter().filter(|i| i.enabled).count();
    ui.label(RichText::new(format!("{} startup apps, {enabled} enabled", items.len())).weak());

    let mut toggle: Option<(usize, bool)> = None;
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::initial(210.0).at_least(100.0).clip(true))
        .column(Column::initial(170.0).at_least(80.0).clip(true))
        .column(Column::initial(80.0).at_least(70.0))
        .column(Column::initial(80.0).at_least(70.0))
        .column(Column::initial(130.0).at_least(80.0))
        .column(Column::initial(180.0).at_least(100.0).clip(true))
        .column(Column::remainder().at_least(150.0).clip(true))
        .header(24.0, |mut h| {
            for t in ["Name", "Publisher", "Status", "", "Running now", "Starts from", "Command"] {
                h.col(|ui| {
                    ui.strong(t);
                });
            }
        })
        .body(|body| {
            body.rows(24.0, items.len(), |mut row| {
                let i = row.index();
                let it = &items[i];
                row.col(|ui| {
                    ui.label(&it.name);
                });
                row.col(|ui| {
                    ui.label(RichText::new(&it.publisher).weak());
                });
                row.col(|ui| {
                    if it.enabled {
                        ui.label(RichText::new("Enabled").color(Color32::from_rgb(130, 210, 140)));
                    } else {
                        ui.label(RichText::new("Disabled").color(Color32::from_gray(140)));
                    }
                });
                row.col(|ui| {
                    let label = if it.enabled { "Disable" } else { "Enable" };
                    let tip = if it.machine_wide && !admin { "Starts for all users, so this needs admin." } else { "Takes effect next time you sign in." };
                    if ui.small_button(label).on_hover_text(tip).clicked() {
                        toggle = Some((i, !it.enabled));
                    }
                });
                row.col(|ui| match running.get(&it.exe.to_lowercase()) {
                    Some((n, ram)) => {
                        let t = if *n > 1 { format!("Yes ×{n}, {}", fmt_bytes(*ram)) } else { format!("Yes, {}", fmt_bytes(*ram)) };
                        ui.label(t);
                    }
                    None => {
                        ui.label(RichText::new("—").weak());
                    }
                });
                row.col(|ui| {
                    ui.label(RichText::new(it.source).weak());
                });
                row.col(|ui| {
                    ui.label(RichText::new(&it.command).weak().monospace());
                });
                row.response().context_menu(|ui| {
                    if ui.button(if it.enabled { "Disable" } else { "Enable" }).clicked() {
                        toggle = Some((i, !it.enabled));
                        ui.close();
                    }
                    if ui.button("Open file location").clicked() {
                        crate::sys::show_in_explorer(&it.exe);
                        ui.close();
                    }
                    if ui.button("Search online").clicked() {
                        winx::search_online(&it.name, &it.publisher);
                        ui.close();
                    }
                    if ui.button("Copy command").clicked() {
                        ui.ctx().copy_text(it.command.clone());
                        ui.close();
                    }
                });
            });
        });

    if let Some((i, on)) = toggle {
        let it = &items[i];
        msg = Some(match winx::set_startup_enabled(it, on) {
            Ok(()) => format!("{} will {}start when you sign in.", it.name, if on { "" } else { "no longer " }),
            Err(e) => format!("Couldn't change {}: {e}", it.name),
        });
        st.items = Some(winx::startup_items());
    }
    msg
}
