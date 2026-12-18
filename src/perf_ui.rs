//! The Performance tab: a list of devices on the left (CPU, Memory, Disks,
//! Wi-Fi, Ethernet, GPUs), each with a mini graph, and a big graph plus details
//! for the selected one on the right.

use crate::fmt_bytes;
use crate::perf::{NetKind, Snapshot, HISTORY};
use eframe::egui::{self, Color32, Pos2, RichText, Sense, Stroke, Vec2};

const CPU_C: Color32 = Color32::from_rgb(90, 160, 250);
const MEM_C: Color32 = Color32::from_rgb(180, 120, 250);
const DISK_C: Color32 = Color32::from_rgb(110, 200, 120);
const NET_C: Color32 = Color32::from_rgb(240, 170, 80);
const NET_SEND_C: Color32 = Color32::from_rgb(240, 110, 140);
const GPU_C: Color32 = Color32::from_rgb(80, 200, 200);

pub fn fmt_rate(bytes_per_s: f64) -> String {
    let bits = bytes_per_s * 8.0;
    if bits >= 1e9 {
        format!("{:.1} Gbps", bits / 1e9)
    } else if bits >= 1e6 {
        format!("{:.1} Mbps", bits / 1e6)
    } else if bits >= 1e3 {
        format!("{:.0} Kbps", bits / 1e3)
    } else {
        format!("{:.0} bps", bits)
    }
}

fn fmt_bps_link(bps: f64) -> String {
    if bps >= 1e9 {
        format!("{:.1} Gbps", bps / 1e9)
    } else if bps > 0.0 {
        format!("{:.0} Mbps", bps / 1e6)
    } else {
        "—".into()
    }
}

fn fmt_uptime(s: u64) -> String {
    format!("{}d {:02}h {:02}m", s / 86400, (s / 3600) % 24, (s / 60) % 60)
}

fn fmt_rw(b: f64) -> String {
    format!("{}/s", fmt_bytes(b as u64))
}

/// Draws a filled line graph. `series` are (values, color); `max` is the top of the graph.
fn graph(ui: &mut egui::Ui, size: Vec2, series: &[(&[f32], Color32)], max: f32, grid: bool) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let p = ui.painter_at(rect);
    let bg = if ui.visuals().dark_mode { Color32::from_gray(22) } else { Color32::from_gray(250) };
    p.rect_filled(rect, 3.0, bg);
    let edge = series.first().map(|s| s.1).unwrap_or(Color32::GRAY);
    if grid {
        let gc = edge.gamma_multiply(0.12);
        for i in 1..4 {
            let y = rect.top() + rect.height() * i as f32 / 4.0;
            p.line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], Stroke::new(1.0, gc));
        }
        for i in 1..6 {
            let x = rect.left() + rect.width() * i as f32 / 6.0;
            p.line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], Stroke::new(1.0, gc));
        }
    }
    let max = max.max(1e-6);
    for (si, (vals, color)) in series.iter().enumerate() {
        if vals.len() < 2 {
            continue;
        }
        let n = HISTORY.max(vals.len());
        let start = n - vals.len();
        let pt = |i: usize, v: f32| {
            let x = rect.left() + rect.width() * (start + i) as f32 / (n - 1) as f32;
            let y = rect.bottom() - rect.height() * (v / max).clamp(0.0, 1.0);
            Pos2::new(x, y)
        };
        if si == 0 {
            let mut mesh = egui::Mesh::default();
            let fill = color.gamma_multiply(0.25);
            for i in 0..vals.len() - 1 {
                let (a, b) = (pt(i, vals[i]), pt(i + 1, vals[i + 1]));
                let base = mesh.vertices.len() as u32;
                mesh.colored_vertex(a, fill);
                mesh.colored_vertex(b, fill);
                mesh.colored_vertex(Pos2::new(b.x, rect.bottom()), fill);
                mesh.colored_vertex(Pos2::new(a.x, rect.bottom()), fill);
                mesh.add_triangle(base, base + 1, base + 2);
                mesh.add_triangle(base, base + 2, base + 3);
            }
            p.add(egui::Shape::mesh(mesh));
        }
        let pts: Vec<Pos2> = vals.iter().enumerate().map(|(i, v)| pt(i, *v)).collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.5, *color)));
    }
    p.rect_stroke(rect, 3.0, Stroke::new(1.0, edge.gamma_multiply(0.6)), egui::StrokeKind::Inside);
}

fn net_max(a: &[f32], b: &[f32]) -> f32 {
    let m = a.iter().chain(b.iter()).copied().fold(0.0, f32::max);
    (m * 1.15).max(12_500.0) // at least 100 Kbps tall
}

fn net_title(kind: NetKind) -> &'static str {
    match kind {
        NetKind::WiFi => "Wi-Fi",
        NetKind::Ethernet => "Ethernet",
        NetKind::Bluetooth => "Bluetooth",
        NetKind::Virtual => "VPN / Virtual",
    }
}

struct Card<'a> {
    id: String,
    title: String,
    line: String,
    series: Vec<(&'a [f32], Color32)>,
    max: f32,
}

fn cards(s: &Snapshot) -> Vec<Card<'_>> {
    let mut v = Vec::new();
    v.push(Card {
        id: "cpu".into(),
        title: "CPU".into(),
        line: format!("{:.0}%  {:.2} GHz", s.cpu.util, s.cpu.cur_mhz as f32 / 1000.0),
        series: vec![(&s.cpu.hist[..], CPU_C)],
        max: 100.0,
    });
    let used = s.mem.usable_total.saturating_sub(s.mem.available);
    v.push(Card {
        id: "mem".into(),
        title: "Memory".into(),
        line: format!(
            "{}/{} ({:.0}%)",
            fmt_bytes(used),
            fmt_bytes(s.mem.usable_total),
            used as f64 / s.mem.usable_total.max(1) as f64 * 100.0
        ),
        series: vec![(&s.mem_hist[..], MEM_C)],
        max: 100.0,
    });
    for d in &s.disks {
        v.push(Card {
            id: d.id.clone(),
            title: d.title.clone(),
            line: format!("{:.0}% active", d.active),
            series: vec![(&d.hist[..], DISK_C)],
            max: 100.0,
        });
    }
    for n in &s.nets {
        let title = match (&n.wifi, n.kind) {
            (Some(w), _) if !w.ssid.is_empty() => format!("Wi-Fi  ({})", w.ssid),
            (_, k) => net_title(k).to_string(),
        };
        let line = if n.link_bps <= 0.0 && n.recv == 0.0 && n.sent == 0.0 {
            "Not connected".into()
        } else {
            format!("↓ {}  ↑ {}", fmt_rate(n.recv), fmt_rate(n.sent))
        };
        v.push(Card {
            id: n.id.clone(),
            title,
            line,
            series: vec![(&n.hist_recv[..], NET_C), (&n.hist_sent[..], NET_SEND_C)],
            max: net_max(&n.hist_recv, &n.hist_sent),
        });
    }
    for (i, g) in s.gpus.iter().enumerate() {
        v.push(Card {
            id: g.id.clone(),
            title: format!("GPU {i}"),
            line: format!("{:.0}%  {}", g.util, short_gpu(&g.name)),
            series: vec![(&g.hist[..], GPU_C)],
            max: 100.0,
        });
    }
    v
}

fn short_gpu(name: &str) -> String {
    name.replace("NVIDIA ", "")
        .replace("GeForce ", "")
        .replace("AMD ", "")
        .replace("Radeon(TM) ", "Radeon ")
        .replace("Intel(R) ", "Intel ")
        .replace("(R)", "")
        .replace("(TM)", "")
}

fn stat(ui: &mut egui::Ui, label: &str, value: impl Into<String>) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).small().weak());
        ui.label(RichText::new(value.into()).size(17.0));
    });
    ui.add_space(18.0);
}

fn kv(grid: &mut egui::Ui, k: &str, v: impl Into<String>) {
    grid.label(RichText::new(k).weak());
    grid.label(v.into());
    grid.end_row();
}

pub fn show(ui: &mut egui::Ui, s: &Snapshot, selected: &mut String, procs: usize, open_cache: &mut bool) {
    if !s.ready {
        ui.centered_and_justified(|ui| ui.label("Reading hardware counters…"));
        return;
    }
    let cards = cards(s);
    if !cards.iter().any(|c| &c.id == selected) {
        *selected = "cpu".into();
    }

    egui::Panel::left("perf_list").resizable(false).exact_size(250.0).show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            for c in &cards {
                let is_sel = &c.id == selected;
                let frame = egui::Frame::new()
                    .inner_margin(6.0)
                    .corner_radius(4.0)
                    .fill(if is_sel { ui.visuals().selection.bg_fill.gamma_multiply(0.5) } else { Color32::TRANSPARENT });
                let resp = frame
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            graph(ui, Vec2::new(70.0, 40.0), &c.series, c.max, false);
                            ui.vertical(|ui| {
                                ui.label(RichText::new(&c.title).strong());
                                ui.label(RichText::new(&c.line).small());
                            });
                            ui.allocate_space(Vec2::new(ui.available_width(), 0.0));
                        });
                    })
                    .response
                    .interact(Sense::click());
                if resp.clicked() {
                    *selected = c.id.clone();
                }
            }
        });
    });

    egui::CentralPanel::default().show(ui, |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| detail(ui, s, selected, procs, open_cache));
    });
}

fn header(ui: &mut egui::Ui, title: &str, sub: &str) {
    ui.horizontal(|ui| {
        ui.heading(RichText::new(title).size(26.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(sub).size(15.0));
        });
    });
    ui.add_space(4.0);
}

fn big(ui: &mut egui::Ui, label_l: &str, label_r: &str, series: &[(&[f32], Color32)], max: f32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label_l).small().weak());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(label_r).small().weak());
        });
    });
    let w = ui.available_width();
    graph(ui, Vec2::new(w, 240.0), series, max, true);
    ui.label(RichText::new("60 seconds").small().weak());
    ui.add_space(8.0);
}

fn detail(ui: &mut egui::Ui, s: &Snapshot, id: &str, procs: usize, open_cache: &mut bool) {
    if id == "cpu" {
        let c = &s.cpu;
        header(ui, "CPU", &c.name);
        big(ui, "% Utilization", "100%", &[(&c.hist[..], CPU_C)], 100.0);
        ui.horizontal_wrapped(|ui| {
            stat(ui, "Utilization", format!("{:.0}%", c.util));
            stat(ui, "Speed", format!("{:.2} GHz", c.cur_mhz as f32 / 1000.0));
            stat(ui, "Processes", procs.to_string());
            stat(ui, "Threads", s.mem.threads.to_string());
            stat(ui, "Handles", s.mem.handles.to_string());
            stat(ui, "Up time", fmt_uptime(s.uptime_s));
            stat(ui, "Driver latency (DPC / interrupt)", format!("{:.1}% / {:.1}%", s.dpc, s.interrupt));
        });
        ui.add_space(6.0);
        egui::Grid::new("cpu_kv").num_columns(2).spacing([24.0, 4.0]).show(ui, |g| {
            kv(g, "Base speed", format!("{:.2} GHz", c.base_mhz as f32 / 1000.0));
            kv(g, "Cores", c.cores.to_string());
            kv(g, "Logical processors", c.logical.to_string());
        });
        ui.add_space(10.0);
        ui.label(RichText::new("Each logical processor").strong());
        ui.horizontal_wrapped(|ui| {
            for (i, v) in c.per_core.iter().enumerate() {
                ui.vertical(|ui| {
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 54.0), Sense::hover());
                    let p = ui.painter_at(rect);
                    p.rect_filled(rect, 2.0, CPU_C.gamma_multiply(0.12));
                    let h = rect.height() * (v / 100.0);
                    p.rect_filled(
                        egui::Rect::from_min_max(Pos2::new(rect.left(), rect.bottom() - h), rect.right_bottom()),
                        2.0,
                        CPU_C,
                    );
                    resp.on_hover_text(format!("CPU {i}: {v:.0}%"));
                    ui.label(RichText::new(format!("{i}")).small().weak());
                });
            }
        });
        return;
    }

    if id == "mem" {
        let m = &s.mem;
        let used = m.usable_total.saturating_sub(m.available);
        header(ui, "Memory", &format!("{} installed", fmt_bytes(m.installed)));
        big(ui, "% In use", &fmt_bytes(m.usable_total), &[(&s.mem_hist[..], MEM_C)], 100.0);
        ui.horizontal_wrapped(|ui| {
            stat(ui, "In use", fmt_bytes(used));
            stat(ui, "Available", fmt_bytes(m.available));
            ui.vertical(|ui| {
                ui.label(RichText::new("Committed  ⓘ").small().weak()).on_hover_text(
                    "Memory programs have reserved, whether it's in RAM or in the page file on disk. \
                     It can be bigger than your RAM because the page file adds to the limit.",
                );
                ui.label(RichText::new(format!("{} / {}", fmt_bytes(m.commit_total), fmt_bytes(m.commit_limit))).size(17.0));
            });
            ui.add_space(18.0);
            ui.vertical(|ui| {
                ui.label(RichText::new("Cached (click to see where)").small().weak());
                if ui.link(RichText::new(fmt_bytes(s.cache.cached())).size(17.0)).clicked() {
                    *open_cache = true;
                }
            });
            ui.add_space(18.0);
        });
        egui::Grid::new("mem_kv").num_columns(2).spacing([24.0, 4.0]).show(ui, |g| {
            kv(g, "Paged pool", fmt_bytes(m.kernel_paged));
            kv(g, "Non-paged pool", fmt_bytes(m.kernel_nonpaged));
            kv(g, "Hardware reserved", fmt_bytes(m.installed.saturating_sub(m.usable_total)));
        });
        ui.add_space(6.0);
        ui.label(RichText::new("The Processes tab shows which programs are using it.").weak());
        return;
    }

    if let Some(d) = s.disks.iter().find(|d| d.id == id) {
        header(ui, &d.title, "");
        big(ui, "Active time", "100%", &[(&d.hist[..], DISK_C)], 100.0);
        ui.horizontal_wrapped(|ui| {
            stat(ui, "Active time", format!("{:.0}%", d.active));
            stat(ui, "Read speed", fmt_rw(d.read));
            stat(ui, "Write speed", fmt_rw(d.write));
            if d.total > 0 {
                stat(ui, "Used", format!("{} / {}", fmt_bytes(d.total - d.free), fmt_bytes(d.total)));
                stat(ui, "Free", fmt_bytes(d.free));
            }
        });
        return;
    }

    if let Some(n) = s.nets.iter().find(|n| n.id == id) {
        header(ui, net_title(n.kind), &n.name);
        let max = net_max(&n.hist_recv, &n.hist_sent);
        big(
            ui,
            "Throughput  (orange = download, pink = upload)",
            &fmt_rate(max as f64),
            &[(&n.hist_recv[..], NET_C), (&n.hist_sent[..], NET_SEND_C)],
            max,
        );
        ui.horizontal_wrapped(|ui| {
            stat(ui, "Download", fmt_rate(n.recv));
            stat(ui, "Upload", fmt_rate(n.sent));
            stat(ui, "Link speed", fmt_bps_link(n.link_bps));
        });
        egui::Grid::new("net_kv").num_columns(2).spacing([24.0, 4.0]).show(ui, |g| {
            kv(g, "Adapter", n.name.clone());
            if let Some(w) = &n.wifi {
                kv(g, "State", w.state.clone());
                if !w.ssid.is_empty() {
                    kv(g, "Network (SSID)", w.ssid.clone());
                }
                if !w.signal.is_empty() {
                    kv(g, "Signal strength", w.signal.clone());
                }
                if !w.band.is_empty() {
                    kv(g, "Band", w.band.clone());
                }
                if !w.radio.is_empty() {
                    kv(g, "Wi-Fi type", w.radio.clone());
                }
                if !w.rx_mbps.is_empty() {
                    kv(g, "Link rate (down / up)", format!("{} / {} Mbps", w.rx_mbps, w.tx_mbps));
                }
            }
        });
        return;
    }

    if let Some((i, g)) = s.gpus.iter().enumerate().find(|(_, g)| g.id == id) {
        header(ui, &format!("GPU {i}"), &g.name);
        big(ui, "Utilization (busiest engine)", "100%", &[(&g.hist[..], GPU_C)], 100.0);
        ui.horizontal_wrapped(|ui| {
            stat(ui, "Utilization", format!("{:.0}%", g.util));
            if g.ded_total > 0 {
                stat(ui, "Dedicated memory", format!("{} / {}", fmt_bytes(g.ded_used), fmt_bytes(g.ded_total)));
            }
            stat(ui, "Shared memory", format!("{} / {}", fmt_bytes(g.shared_used), fmt_bytes(g.shared_total)));
        });
        if !g.engines.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new("Engines").strong());
            egui::Grid::new("gpu_eng").num_columns(2).spacing([16.0, 4.0]).show(ui, |gr| {
                for (name, v) in &g.engines {
                    gr.label(name);
                    gr.add(egui::ProgressBar::new(v / 100.0).desired_width(260.0).text(format!("{v:.0}%")));
                    gr.end_row();
                }
            });
        }
        ui.add_space(6.0);
        ui.label(RichText::new("Sort the Processes tab by GPU to see which programs are using it.").weak());
    }
}
