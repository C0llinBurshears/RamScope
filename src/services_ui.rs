//! Services tab: every Windows service, with Start / Stop / Restart.

use crate::winx::{self, Service};
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense};
use egui_extras::{Column, TableBuilder};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct State {
    pub search: String,
    list: Vec<Service>,
    loaded: Option<Instant>,
    start_types: HashMap<String, u32>,
    types_loaded: bool,
    sel: Option<String>,
    only_running: bool,
    /// Messages from background restarts.
    inbox: Arc<Mutex<Vec<String>>>,
}

pub enum Out {
    Status(String),
    GoProcess(u32),
}

impl State {
    /// Process IDs that host at least one running service.
    pub fn pids(&self) -> HashSet<u32> {
        self.list.iter().filter(|s| s.pid > 0).map(|s| s.pid).collect()
    }

    /// Cheap refresh of states and PIDs (no start types).
    pub fn refresh_light(&mut self) {
        self.list = winx::services(false);
        self.loaded = Some(Instant::now());
    }

    fn refresh_full(&mut self) {
        let list = winx::services(true);
        self.start_types = list.iter().filter_map(|s| s.start_type.map(|t| (s.name.clone(), t))).collect();
        self.list = list;
        self.types_loaded = true;
        self.loaded = Some(Instant::now());
    }

    pub fn stale(&self, secs: u64) -> bool {
        self.loaded.map(|t| t.elapsed() > Duration::from_secs(secs)).unwrap_or(true)
    }
}

fn state_color(s: u32) -> Color32 {
    match s {
        4 => Color32::from_rgb(130, 210, 140),
        1 => Color32::from_gray(140),
        _ => Color32::from_rgb(240, 180, 90),
    }
}

pub fn show(ui: &mut egui::Ui, st: &mut State, admin: bool) -> Vec<Out> {
    let mut out = Vec::new();
    if !st.types_loaded {
        st.refresh_full();
    } else if st.stale(3) {
        st.refresh_light();
    }
    if let Ok(mut inbox) = st.inbox.lock() {
        for m in inbox.drain(..) {
            out.push(Out::Status(m));
        }
    }

    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut st.search).hint_text("Search name, description or PID…").desired_width(260.0));
        ui.checkbox(&mut st.only_running, "Only running");
        if ui.button("Refresh").clicked() {
            st.refresh_full();
        }
        if ui.button("Open Services app").clicked() {
            let _ = winx::run_task("services.msc", false);
        }
        if !admin {
            ui.label(RichText::new("Starting and stopping services needs admin.").color(Color32::from_rgb(240, 180, 90)));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let running = st.list.iter().filter(|s| s.state == 4).count();
            ui.label(RichText::new(format!("{} services, {running} running", st.list.len())).weak());
        });
    });
    ui.add_space(4.0);

    let q = st.search.trim().to_lowercase();
    let rows: Vec<&Service> = st
        .list
        .iter()
        .filter(|s| !st.only_running || s.state == 4)
        .filter(|s| {
            q.is_empty()
                || s.name.to_lowercase().contains(&q)
                || s.display.to_lowercase().contains(&q)
                || (s.pid > 0 && s.pid.to_string() == q)
        })
        .collect();

    let mut clicked = None;
    let mut act: Option<(&'static str, String)> = None;
    let sel = st.sel.clone();
    let types = &st.start_types;
    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .sense(Sense::click())
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(Column::initial(200.0).at_least(100.0).clip(true))
        .column(Column::initial(330.0).at_least(120.0).clip(true))
        .column(Column::initial(90.0).at_least(70.0))
        .column(Column::initial(110.0).at_least(80.0))
        .column(Column::initial(70.0).at_least(50.0))
        .column(Column::remainder().at_least(160.0))
        .header(24.0, |mut h| {
            for t in ["Name", "Description", "Status", "Startup type", "PID", ""] {
                h.col(|ui| {
                    ui.strong(t);
                });
            }
        })
        .body(|body| {
            body.rows(24.0, rows.len(), |mut row| {
                let s = rows[row.index()];
                row.set_selected(sel.as_deref() == Some(s.name.as_str()));
                row.col(|ui| {
                    ui.label(&s.name);
                });
                row.col(|ui| {
                    ui.label(&s.display);
                });
                row.col(|ui| {
                    ui.label(RichText::new(winx::state_name(s.state)).color(state_color(s.state)));
                });
                row.col(|ui| {
                    ui.label(types.get(&s.name).map(|t| winx::start_type_name(*t)).unwrap_or(""));
                });
                row.col(|ui| {
                    if s.pid > 0 {
                        ui.label(RichText::new(s.pid.to_string()).monospace());
                    }
                });
                row.col(|ui| {
                    ui.horizontal(|ui| {
                        if s.state == 1 {
                            if ui.small_button("Start").clicked() {
                                act = Some(("start", s.name.clone()));
                            }
                        } else if s.state == 4 && s.can_stop {
                            if ui.small_button("Stop").clicked() {
                                act = Some(("stop", s.name.clone()));
                            }
                            if ui.small_button("Restart").clicked() {
                                act = Some(("restart", s.name.clone()));
                            }
                        }
                    });
                });
                let resp = row.response();
                if resp.clicked() {
                    clicked = Some(s.name.clone());
                }
                resp.context_menu(|ui| {
                    if s.state == 1 && ui.button("Start").clicked() {
                        act = Some(("start", s.name.clone()));
                        ui.close();
                    }
                    if s.state == 4 && s.can_stop {
                        if ui.button("Stop").clicked() {
                            act = Some(("stop", s.name.clone()));
                            ui.close();
                        }
                        if ui.button("Restart").clicked() {
                            act = Some(("restart", s.name.clone()));
                            ui.close();
                        }
                    }
                    if s.pid > 0 && ui.button("Go to process").clicked() {
                        act = Some(("goto", s.pid.to_string()));
                        ui.close();
                    }
                    if ui.button("Search online").clicked() {
                        winx::search_online(&s.name, &s.display);
                        ui.close();
                    }
                    if ui.button("Copy name").clicked() {
                        ui.ctx().copy_text(s.name.clone());
                        ui.close();
                    }
                });
            });
        });
    if let Some(c) = clicked {
        st.sel = Some(c);
    }
    if let Some((what, name)) = act {
        match what {
            "start" => out.push(Out::Status(match winx::start_service(&name) {
                Ok(()) => format!("Starting {name}…"),
                Err(e) => format!("Couldn't start {name}: {e}"),
            })),
            "stop" => out.push(Out::Status(match winx::stop_service(&name) {
                Ok(()) => format!("Stopping {name}…"),
                Err(e) => format!("Couldn't stop {name}: {e}"),
            })),
            "restart" => {
                let inbox = st.inbox.clone();
                let n = name.clone();
                winx::restart_service(name, move |r| {
                    if let Ok(mut i) = inbox.lock() {
                        i.push(match r {
                            Ok(()) => format!("Restarted {n}."),
                            Err(e) => format!("Couldn't restart {n}: {e}"),
                        });
                    }
                });
                out.push(Out::Status("Restarting…".into()));
            }
            "goto" => {
                if let Ok(pid) = name.parse() {
                    out.push(Out::GoProcess(pid));
                }
            }
            _ => {}
        }
        st.loaded = None;
    }
    out
}
