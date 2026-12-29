use eframe::egui;
use opsdeck::drills::{self, DrillScenario};
use opsdeck::logs::{self, LogStore, Severity};
use opsdeck::preflight::{self, Finding, Risk};
use opsdeck::triage::{self, Workload};
use regex::Regex;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

// --- Aeri-Inspired 3-Tier OLED Palette ---
const BG_OLED: egui::Color32 = egui::Color32::from_rgb(9, 9, 14);
const BG_RAIL: egui::Color32 = egui::Color32::from_rgb(12, 12, 19);
const BG_CARD: egui::Color32 = egui::Color32::from_rgb(19, 19, 29);
const BG_CARD_HOVER: egui::Color32 = egui::Color32::from_rgb(27, 26, 41);
const BG_CARD_ACTIVE: egui::Color32 = egui::Color32::from_rgb(35, 27, 56);
const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(35, 35, 51);
const EDGE_HIGHLIGHT: egui::Color32 = egui::Color32::from_rgba_premultiplied(255, 255, 255, 22);
const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(238, 240, 248);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(142, 146, 168);

const ACCENT: egui::Color32 = egui::Color32::from_rgb(168, 85, 247);
const CYAN: egui::Color32 = egui::Color32::from_rgb(56, 189, 248);
const EMERALD: egui::Color32 = egui::Color32::from_rgb(52, 211, 153);
const AMBER: egui::Color32 = egui::Color32::from_rgb(251, 191, 36);
const ROSE: egui::Color32 = egui::Color32::from_rgb(251, 113, 133);

#[derive(PartialEq, Eq, Clone, Copy)]
enum Tab {
    Triage,
    Logs,
    Preflight,
    Drills,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Tab::Triage => "Triage",
            Tab::Logs => "Logs & RCA",
            Tab::Preflight => "Preflight",
            Tab::Drills => "On-Call Drills",
        }
    }
}

enum WorkerMsg {
    TriageDone(Vec<Workload>, String),
    ActionDone(String, bool),
    EventsDone(String, String),
    LogsDone(String, String),
    TailLine(String),
    PreflightDone(Vec<Finding>, String),
    Error(String),
}

struct Toast {
    text: String,
    color: egui::Color32,
    expires_at: Instant,
}

struct OpsDeckApp {
    tab: Tab,
    last_title_tab: Option<Tab>,
    status: String,
    is_busy: bool,
    toast: Option<Toast>,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,

    // Triage
    workloads: Vec<Workload>,
    triage_summary: String,
    triage_only_unhealthy: bool,
    events_panel: Option<(String, String)>,

    // Logs
    log_store: LogStore,
    log_path_input: String,
    log_query: String,
    log_severity: Severity,
    pretty_json: bool,
    filtered_indices: Vec<usize>,
    filter_dirty: bool,
    pending_scroll_offset: Option<f32>,
    tail_child: Option<Child>,
    tail_label: Option<String>,

    // Preflight
    scan_path_input: String,
    findings: Vec<Finding>,
    preflight_filter: Option<Risk>,

    // Drills
    scenarios: Vec<DrillScenario>,
    scores: HashMap<String, u64>,
    selected_drill: usize,
    active_drill_id: Option<String>,
    drill_started: Option<Instant>,
    drill_feedback: String,
    hint_level: u8,
}

impl OpsDeckApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        apply_aeri_theme(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();

        let mut log_store = LogStore::default();
        log_store.load_text("Sample Outage (payments-api)", &logs::sample_incident_log());
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());

        let mut app = Self {
            tab: Tab::Triage,
            last_title_tab: None,
            status: "Scanning local targets...".into(),
            is_busy: true,
            toast: None,
            tx,
            rx,
            workloads: Vec::new(),
            triage_summary: "Connecting to Docker, Kubernetes, and systemd...".into(),
            triage_only_unhealthy: false,
            events_panel: None,
            log_store,
            log_path_input: "/var/log/syslog".into(),
            log_query: String::new(),
            log_severity: Severity::All,
            pretty_json: true,
            filtered_indices: Vec::new(),
            filter_dirty: true,
            pending_scroll_offset: None,
            tail_child: None,
            tail_label: None,
            scan_path_input: home,
            findings: Vec::new(),
            preflight_filter: None,
            scenarios: drills::all_scenarios(),
            scores: drills::load_scores(),
            selected_drill: 0,
            active_drill_id: None,
            drill_started: None,
            drill_feedback: "Pick a scenario and click 'Start Incident' to begin the MTTR clock.".into(),
            hint_level: 0,
        };
        app.recompute_log_filter();
        app.spawn_triage_scan();
        app
    }

    fn push_toast(&mut self, text: impl Into<String>, color: egui::Color32) {
        let msg = text.into();
        self.status = msg.clone();
        self.toast = Some(Toast {
            text: msg,
            color,
            expires_at: Instant::now() + Duration::from_secs(3),
        });
    }

    fn stop_tail(&mut self) {
        if let Some(mut c) = self.tail_child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.tail_label = None;
    }

    fn start_live_tail(&mut self, w: &Workload) {
        self.stop_tail();
        match triage::spawn_live_tail(w) {
            Ok(mut child) => {
                let label = format!("LIVE: {}/{}", w.source, w.name);
                self.log_store.clear(label.clone());
                self.filter_dirty = true;
                self.tail_label = Some(label.clone());
                self.tab = Tab::Logs;
                self.push_toast(format!("Tailing {label}"), EMERALD);

                if let Some(stdout) = child.stdout.take() {
                    let tx = self.tx.clone();
                    thread::spawn(move || {
                        let reader = BufReader::new(stdout);
                        for line in reader.lines().map_while(Result::ok) {
                            if tx.send(WorkerMsg::TailLine(line)).is_err() {
                                break;
                            }
                        }
                    });
                }
                if let Some(stderr) = child.stderr.take() {
                    let tx = self.tx.clone();
                    thread::spawn(move || {
                        let reader = BufReader::new(stderr);
                        for line in reader.lines().map_while(Result::ok) {
                            if tx.send(WorkerMsg::TailLine(line)).is_err() {
                                break;
                            }
                        }
                    });
                }
                self.tail_child = Some(child);
            }
            Err(e) => self.push_toast(e, ROSE),
        }
    }

    fn spawn_triage_scan(&mut self) {
        self.is_busy = true;
        self.status = "Scanning Docker, K8s & systemd...".into();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (workloads, summary) = triage::scan_all();
            let _ = tx.send(WorkerMsg::TriageDone(workloads, summary));
        });
    }

    fn spawn_restart(&mut self, w: Workload) {
        self.is_busy = true;
        self.status = format!("Restarting {}...", w.name);
        let tx = self.tx.clone();
        thread::spawn(move || match triage::restart_workload(&w) {
            Ok(msg) => {
                let _ = tx.send(WorkerMsg::ActionDone(msg, true));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(e));
            }
        });
    }

    fn spawn_events(&mut self, w: Workload) {
        self.is_busy = true;
        self.status = format!("Inspecting events for {}...", w.name);
        let tx = self.tx.clone();
        thread::spawn(move || match triage::inspect_events(&w) {
            Ok(text) => {
                let _ = tx.send(WorkerMsg::EventsDone(w.name, text));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(e));
            }
        });
    }

    fn spawn_fetch_logs(&mut self, w: Workload) {
        self.stop_tail();
        self.is_busy = true;
        self.status = format!("Fetching logs for {}...", w.name);
        let tx = self.tx.clone();
        thread::spawn(move || match triage::fetch_logs(&w) {
            Ok(text) => {
                let _ = tx.send(WorkerMsg::LogsDone(format!("{}/{}", w.source, w.name), text));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(e));
            }
        });
    }

    fn spawn_load_log_file(&mut self, path: String) {
        self.stop_tail();
        self.is_busy = true;
        self.status = format!("Reading {}...", ellide_start(&path, 36));
        let tx = self.tx.clone();
        thread::spawn(move || match std::fs::read_to_string(&path) {
            Ok(content) => {
                let _ = tx.send(WorkerMsg::LogsDone(path, content));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(format!("Read error: {e}")));
            }
        });
    }

    fn spawn_preflight_scan(&mut self, dir: String) {
        self.is_busy = true;
        self.status = format!("Scanning {}...", ellide_start(&dir, 36));
        let tx = self.tx.clone();
        thread::spawn(move || match preflight::scan_dir(&dir) {
            Ok(f) => {
                let msg = format!("Preflight complete · {} findings", f.len());
                let _ = tx.send(WorkerMsg::PreflightDone(f, msg));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(e));
            }
        });
    }

    fn recompute_log_filter(&mut self) {
        self.filtered_indices.clear();
        let q = self.log_query.trim();
        let re = if !q.is_empty() {
            Regex::new(&format!("(?i){q}")).ok()
        } else {
            None
        };
        let q_lower = q.to_lowercase();

        for (i, line) in self.log_store.lines.iter().enumerate() {
            let sev_ok = match self.log_severity {
                Severity::All => true,
                Severity::Error => line.level == Severity::Error,
                Severity::Warn => line.level == Severity::Warn || line.level == Severity::Error,
                Severity::Info => line.level == Severity::Info,
            };
            if !sev_ok {
                continue;
            }
            if !q.is_empty() {
                let matched = if let Some(ref r) = re {
                    r.is_match(&line.text)
                } else {
                    line.text.to_lowercase().contains(&q_lower)
                };
                if !matched {
                    continue;
                }
            }
            self.filtered_indices.push(i);
        }
        self.filter_dirty = false;
    }
}

fn ellide_start(path: &str, max_chars: usize) -> String {
    let chars: Vec<char> = path.chars().collect();
    if chars.len() <= max_chars {
        return path.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let tail: String = chars[chars.len() - keep..].iter().collect();
    format!("…{tail}")
}

fn parse_metric_fraction(raw: &str, cap: f32) -> Option<f32> {
    let cleaned = raw.trim().trim_end_matches('%');
    if let Ok(pct) = cleaned.parse::<f32>() {
        if raw.contains('%') {
            return Some((pct / cap.max(1.0)).clamp(0.0, 1.0));
        }
    }
    let digits: String = raw
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let val = digits.parse::<f32>().ok()?;
    if val <= 0.0 {
        return Some(0.0);
    }
    if raw.to_lowercase().contains("gib") || raw.to_lowercase().contains("g") {
        Some((val * 1024.0 / cap).clamp(0.0, 1.0))
    } else {
        Some((val / cap).clamp(0.0, 1.0))
    }
}

fn apply_aeri_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG_OLED;
    visuals.window_fill = BG_OLED;
    visuals.extreme_bg_color = BG_CARD;
    visuals.faint_bg_color = BG_RAIL;
    visuals.override_text_color = Some(TEXT_PRIMARY);

    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.inactive.rounding = egui::Rounding::same(8.0_f32);

    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.55));
    visuals.widgets.hovered.rounding = egui::Rounding::same(8.0_f32);

    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.widgets.active.rounding = egui::Rounding::same(8.0_f32);

    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.32);
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, BORDER_SUBTLE);

    let mut style = (*ctx.style()).clone();
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(10.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 7.0);
    style.animation_time = 0.14;
    ctx.set_style(style);
}

fn elevated_card<R>(
    ui: &mut egui::Ui,
    fill: egui::Color32,
    border: egui::Color32,
    rounding: f32,
    margin: egui::Margin,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let inner = egui::Frame::none()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(rounding)
        .inner_margin(margin)
        .show(ui, add_contents);

    let rect = inner.response.rect;
    let top_line = egui::Rect::from_min_max(
        egui::pos2(rect.left() + rounding, rect.top() + 0.5),
        egui::pos2(rect.right() - rounding, rect.top() + 1.5),
    );
    ui.painter().rect_filled(top_line, 1.0, EDGE_HIGHLIGHT);
    inner.inner
}

fn stat_card(ui: &mut egui::Ui, label: &str, value: &str, accent: egui::Color32) {
    elevated_card(
        ui,
        BG_CARD,
        BORDER_SUBTLE,
        12.0,
        egui::Margin::symmetric(16.0, 11.0),
        |ui| {
            ui.set_min_width(152.0);
            ui.label(egui::RichText::new(label).size(11.0).strong().color(TEXT_MUTED));
            ui.add_space(3.0);
            ui.label(egui::RichText::new(value).size(24.0).strong().color(accent));
        },
    );
}

fn pill_button(ui: &mut egui::Ui, label: &str, active: bool, active_color: egui::Color32) -> bool {
    let fill = if active {
        active_color.gamma_multiply(0.24)
    } else {
        BG_CARD
    };
    let stroke = if active {
        egui::Stroke::new(1.0_f32, active_color.gamma_multiply(0.8))
    } else {
        egui::Stroke::new(1.0_f32, BORDER_SUBTLE)
    };
    let text_col = if active { TEXT_PRIMARY } else { TEXT_MUTED };
    let btn = egui::Button::new(egui::RichText::new(label).size(12.5).color(text_col))
        .fill(fill)
        .stroke(stroke)
        .rounding(16.0_f32);
    ui.add(btn).clicked()
}

fn primary_button(ui: &mut egui::Ui, label: &str) -> bool {
    let btn = egui::Button::new(egui::RichText::new(label).strong().color(egui::Color32::WHITE))
        .fill(ACCENT)
        .stroke(egui::Stroke::NONE)
        .rounding(16.0_f32);
    ui.add(btn).clicked()
}

fn status_badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.14))
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .rounding(12.0_f32)
        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(7.0, 7.0), egui::Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.2, color);
                ui.label(egui::RichText::new(text).size(11.5).strong().color(color));
            });
        });
}

fn mini_meter(ui: &mut egui::Ui, label: &str, raw_val: &str, frac: Option<f32>, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        ui.label(egui::RichText::new(format!("{label} {raw_val}")).monospace().size(11.5).color(color));
        if let Some(f) = frac {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(46.0, 6.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 3.0, BG_OLED);
            if f > 0.0 {
                let fill_rect = egui::Rect::from_min_max(
                    rect.min,
                    egui::pos2(rect.left() + rect.width() * f, rect.bottom()),
                );
                let bar_col = if f > 0.85 { ROSE } else { color };
                ui.painter().rect_filled(fill_rect, 3.0, bar_col);
            }
        }
    });
}

impl eframe::App for OpsDeckApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_title_tab != Some(self.tab) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
                "OpsDeck — {}",
                self.tab.title()
            )));
            self.last_title_tab = Some(self.tab);
        }

        if let Some(ref t) = self.toast {
            if Instant::now() >= t.expires_at {
                self.toast = None;
            }
        }

        // Drag-and-drop log file support anywhere on the window
        let dropped: Vec<_> = ctx.input(|i| i.raw.dropped_files.clone());
        if let Some(file) = dropped.first() {
            if let Some(ref path) = file.path {
                let p = path.display().to_string();
                self.log_path_input = p.clone();
                self.spawn_load_log_file(p);
            }
        }

        let mut received = false;
        let mut need_refresh = false;
        while let Ok(msg) = self.rx.try_recv() {
            received = true;
            match msg {
                WorkerMsg::TriageDone(workloads, summary) => {
                    self.is_busy = false;
                    self.workloads = workloads;
                    self.triage_summary = summary;
                    self.status = "Live targets synced".into();
                }
                WorkerMsg::ActionDone(msg, refresh) => {
                    self.is_busy = false;
                    self.push_toast(msg, EMERALD);
                    if refresh {
                        need_refresh = true;
                    }
                }
                WorkerMsg::EventsDone(name, text) => {
                    self.is_busy = false;
                    self.events_panel = Some((name.clone(), text));
                    self.status = format!("Events loaded for {name}");
                }
                WorkerMsg::LogsDone(label, text) => {
                    self.is_busy = false;
                    self.log_store.load_text(label.clone(), &text);
                    self.filter_dirty = true;
                    self.tab = Tab::Logs;
                    self.push_toast(format!("Loaded {}", ellide_start(&label, 34)), CYAN);
                }
                WorkerMsg::TailLine(line) => {
                    self.log_store.append_line(&line);
                    self.filter_dirty = true;
                }
                WorkerMsg::PreflightDone(findings, summary) => {
                    self.is_busy = false;
                    self.findings = findings;
                    self.push_toast(summary, ACCENT);
                }
                WorkerMsg::Error(e) => {
                    self.is_busy = false;
                    self.push_toast(e, ROSE);
                }
            }
        }

        if need_refresh {
            self.spawn_triage_scan();
        }
        if self.filter_dirty {
            self.recompute_log_filter();
        }

        if received
            || self.is_busy
            || self.drill_started.is_some()
            || self.tail_child.is_some()
            || self.toast.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        // Top Header
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(BG_RAIL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(18.0, 12.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                    ui.painter().circle_filled(dot_rect.center(), 5.5, ACCENT.gamma_multiply(0.35));
                    ui.painter().circle_filled(dot_rect.center(), 3.2, ACCENT);
                    ui.label(egui::RichText::new("OpsDeck").size(20.0).strong().color(TEXT_PRIMARY));
                    ui.label(egui::RichText::new("SRE Workbench").size(13.0).color(TEXT_MUTED));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(egui::RichText::new(&self.status).size(12.5).color(TEXT_MUTED));
                        if self.tail_child.is_some() {
                            status_badge(ui, "LIVE TAIL", ROSE);
                        } else if self.is_busy {
                            status_badge(ui, "WORKING", ACCENT);
                        } else {
                            status_badge(ui, "READY", EMERALD);
                        }
                    });
                });

                if self.is_busy {
                    ui.add_space(6.0);
                    let t = (ui.input(|i| i.time) as f32 * 1.35).fract();
                    let bar = ui.allocate_space(egui::vec2(ui.available_width(), 2.5)).1;
                    ui.painter().rect_filled(bar, 2.0, BORDER_SUBTLE);
                    let seg_w = bar.width() * 0.24;
                    let x = bar.left() + (bar.width() + seg_w) * t - seg_w;
                    let seg = egui::Rect::from_min_max(
                        egui::pos2(x.max(bar.left()), bar.top()),
                        egui::pos2((x + seg_w).min(bar.right()), bar.bottom()),
                    );
                    ui.painter().rect_filled(seg, 2.0, ACCENT);
                }
            });

        // Left Navigation Rail
        egui::SidePanel::left("nav")
            .default_width(228.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(BG_RAIL)
                    .stroke(egui::Stroke::new(1.0_f32, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(12.0, 14.0)),
            )
            .show(ctx, |ui| {
                ui.label(egui::RichText::new("WORKSPACE").size(11.0).strong().color(TEXT_MUTED));
                ui.add_space(8.0);

                let nav_items = [
                    (Tab::Triage, "Triage", "Docker · K8s · Metrics"),
                    (Tab::Logs, "Logs & RCA", "Drop File · Tail · JSON"),
                    (Tab::Preflight, "Preflight", "TF · K8s · CI · Docker"),
                    (Tab::Drills, "On-Call Drills", "Chaos · MTTR Best"),
                ];

                for (tab, title, sub) in nav_items {
                    let active = self.tab == tab;
                    let id = ui.make_persistent_id(title);
                    let desired = egui::vec2(ui.available_width(), 56.0);
                    let (rect, resp) = ui.allocate_exact_size(desired, egui::Sense::click());
                    let hover_t = ui.ctx().animate_bool(id, resp.hovered());

                    let bg = if active {
                        BG_CARD_ACTIVE
                    } else if hover_t > 0.01 {
                        BG_CARD_HOVER
                    } else {
                        BG_CARD
                    };
                    let stroke = if active {
                        egui::Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.75))
                    } else {
                        egui::Stroke::new(1.0_f32, BORDER_SUBTLE)
                    };

                    ui.painter().rect(rect, 10.0, bg, stroke);
                    ui.painter().rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 10.0, rect.top() + 0.5),
                            egui::pos2(rect.right() - 10.0, rect.top() + 1.5),
                        ),
                        1.0,
                        EDGE_HIGHLIGHT,
                    );

                    if active {
                        let bar = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 3.5, rect.top() + 10.0),
                            egui::pos2(rect.left() + 7.0, rect.bottom() - 10.0),
                        );
                        ui.painter().rect_filled(bar, 2.0, ACCENT);
                    }

                    ui.painter().text(
                        egui::pos2(rect.left() + 17.0, rect.top() + 12.0),
                        egui::Align2::LEFT_TOP,
                        title,
                        egui::FontId::proportional(14.5),
                        if active { TEXT_PRIMARY } else { egui::Color32::from_rgb(210, 214, 228) },
                    );
                    ui.painter().text(
                        egui::pos2(rect.left() + 17.0, rect.top() + 32.0),
                        egui::Align2::LEFT_TOP,
                        sub,
                        egui::FontId::proportional(11.5),
                        TEXT_MUTED,
                    );

                    if resp.clicked() {
                        self.tab = tab;
                    }
                    ui.add_space(6.0);
                }

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.label(egui::RichText::new("Drop any .log file onto window").size(11.0).color(TEXT_MUTED));
                });
            });

        // Main Workspace
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_OLED).inner_margin(22.0))
            .show(ctx, |ui| match self.tab {
                Tab::Triage => self.ui_triage(ui),
                Tab::Logs => self.ui_logs(ui),
                Tab::Preflight => self.ui_preflight(ui),
                Tab::Drills => self.ui_drills(ui),
            });

        // Floating Toast Banner
        if let Some(ref toast) = self.toast {
            egui::Area::new(egui::Id::new("opsdeck_toast"))
                .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-22.0, -22.0))
                .show(ctx, |ui| {
                    egui::Frame::none()
                        .fill(BG_CARD_ACTIVE)
                        .stroke(egui::Stroke::new(1.0_f32, toast.color.gamma_multiply(0.75)))
                        .rounding(10.0_f32)
                        .inner_margin(egui::Margin::symmetric(14.0, 9.0))
                        .show(ui, |ui| {
                            ui.label(egui::RichText::new(&toast.text).size(12.5).strong().color(toast.color));
                        });
                });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop_tail();
    }
}

impl OpsDeckApp {
    fn ui_triage(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Day-2 Workload Triage").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_button(ui, "Refresh Live") && !self.is_busy {
                    self.spawn_triage_scan();
                }
                if pill_button(ui, "Load Demo Cluster", false, CYAN) {
                    self.workloads = triage::demo_workloads();
                    self.triage_summary = "Demo Cluster loaded — try Events, Restart, or Inspect Logs.".into();
                }
                if pill_button(ui, "Unhealthy Only", self.triage_only_unhealthy, ROSE) {
                    self.triage_only_unhealthy = !self.triage_only_unhealthy;
                }
            });
        });
        ui.label(egui::RichText::new(&self.triage_summary).size(12.5).color(TEXT_MUTED));
        ui.add_space(14.0);

        let total = self.workloads.len();
        let unhealthy = self.workloads.iter().filter(|w| !w.healthy).count();
        let healthy = total.saturating_sub(unhealthy);

        ui.horizontal(|ui| {
            stat_card(ui, "TOTAL WORKLOADS", &total.to_string(), TEXT_PRIMARY);
            stat_card(ui, "UNHEALTHY", &unhealthy.to_string(), if unhealthy > 0 { ROSE } else { EMERALD });
            stat_card(ui, "HEALTHY", &healthy.to_string(), EMERALD);
        });
        ui.add_space(14.0);

        if let Some((ref name, ref ev_text)) = self.events_panel.clone() {
            elevated_card(ui, BG_CARD_ACTIVE, CYAN.gamma_multiply(0.55), 12.0, egui::Margin::same(14.0), |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(format!("Events & Inspect · {name}")).strong().color(CYAN));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if pill_button(ui, "Close", false, ROSE) {
                            self.events_panel = None;
                        }
                    });
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
                    ui.label(egui::RichText::new(ev_text).monospace().size(12.0));
                });
            });
            ui.add_space(12.0);
        }

        if self.workloads.is_empty() {
            elevated_card(ui, BG_CARD, BORDER_SUBTLE, 14.0, egui::Margin::same(28.0), |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("No active workloads detected").size(16.0).strong());
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Start a local Docker container or k3s pod, or preview the incident flow with the demo cluster.")
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(12.0);
                    if primary_button(ui, "Load Demo Cluster") {
                        self.workloads = triage::demo_workloads();
                        self.triage_summary = "Demo Cluster loaded — try Events, Restart, or Inspect Logs.".into();
                    }
                });
            });
            return;
        }

        let mut action_logs: Option<Workload> = None;
        let mut action_tail: Option<Workload> = None;
        let mut action_events: Option<Workload> = None;
        let mut action_restart: Option<Workload> = None;

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for w in &self.workloads {
                    if self.triage_only_unhealthy && w.healthy {
                        continue;
                    }
                    let stroke_col = if w.healthy { BORDER_SUBTLE } else { ROSE.gamma_multiply(0.45) };
                    let fill = if w.healthy { BG_CARD } else { egui::Color32::from_rgb(24, 18, 29) };
                    elevated_card(
                        ui,
                        fill,
                        stroke_col,
                        12.0,
                        egui::Margin::symmetric(16.0, 13.0),
                        |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                status_badge(
                                    ui,
                                    if w.healthy { "HEALTHY" } else { "UNHEALTHY" },
                                    if w.healthy { EMERALD } else { ROSE },
                                );
                                ui.add_space(4.0);
                                ui.label(egui::RichText::new(&w.name).size(15.0).strong());
                                ui.label(egui::RichText::new(format!("{}/{}", w.source, w.namespace)).size(12.0).color(CYAN));
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if pill_button(ui, "Logs", true, ACCENT) {
                                        action_logs = Some(w.clone());
                                    }
                                    if !w.id.starts_with("demo-") && pill_button(ui, "Tail -f", false, EMERALD) {
                                        action_tail = Some(w.clone());
                                    }
                                    if pill_button(ui, "Events", false, CYAN) {
                                        action_events = Some(w.clone());
                                    }
                                    if pill_button(ui, "Restart", false, AMBER) {
                                        action_restart = Some(w.clone());
                                    }
                                });
                            });
                            ui.add_space(7.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{}   ·   {}", w.status, w.detail))
                                        .size(12.5)
                                        .color(TEXT_MUTED),
                                );
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let mem_f = parse_metric_fraction(&w.mem, 512.0);
                                    let cpu_f = parse_metric_fraction(&w.cpu, 100.0);
                                    mini_meter(ui, "MEM", &w.mem, mem_f, AMBER);
                                    ui.add_space(6.0);
                                    mini_meter(ui, "CPU", &w.cpu, cpu_f, CYAN);
                                });
                            });
                        },
                    );
                    ui.add_space(10.0);
                }
            });

        if let Some(w) = action_logs {
            self.spawn_fetch_logs(w);
        } else if let Some(w) = action_tail {
            self.start_live_tail(&w);
        } else if let Some(w) = action_events {
            self.spawn_events(w);
        } else if let Some(w) = action_restart {
            self.spawn_restart(w);
        }
    }

    fn ui_logs(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Log & RCA Inspector").size(22.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if primary_button(ui, "Export Markdown RCA") {
                    match self.log_store.export_rca_markdown() {
                        Ok(p) => self.push_toast(format!("RCA saved: {}", ellide_start(&p.display().to_string(), 32)), EMERALD),
                        Err(e) => self.push_toast(e, ROSE),
                    }
                }
                if self.tail_child.is_some() && pill_button(ui, "Stop Live Tail", true, ROSE) {
                    self.stop_tail();
                    self.push_toast("Live tail stopped", TEXT_MUTED);
                }
                if pill_button(ui, "Sample Outage", false, CYAN) {
                    self.stop_tail();
                    self.log_store
                        .load_text("Sample Outage (payments-api)", &logs::sample_incident_log());
                    self.filter_dirty = true;
                    self.push_toast("Loaded sample outage log", CYAN);
                }
            });
        });
        ui.add_space(10.0);

        elevated_card(ui, BG_CARD, BORDER_SUBTLE, 12.0, egui::Margin::same(12.0), |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("File").color(TEXT_MUTED));
                ui.add_sized([280.0, 28.0], egui::TextEdit::singleline(&mut self.log_path_input));
                if pill_button(ui, "Open", true, ACCENT) && !self.is_busy {
                    self.spawn_load_log_file(self.log_path_input.trim().to_string());
                }
                ui.add_space(6.0);
                ui.label(egui::RichText::new("Regex").color(TEXT_MUTED));
                let resp = ui.add_sized(
                    [200.0, 28.0],
                    egui::TextEdit::singleline(&mut self.log_query)
                        .hint_text("timeout|OOM|503..."),
                );
                if resp.changed() {
                    self.filter_dirty = true;
                }
                if pill_button(ui, "JSON Pretty", self.pretty_json, EMERALD) {
                    self.pretty_json = !self.pretty_json;
                }
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                for (sev, label, col) in [
                    (Severity::All, "All", ACCENT),
                    (Severity::Error, "Errors", ROSE),
                    (Severity::Warn, "Warn+", AMBER),
                    (Severity::Info, "Info", CYAN),
                ] {
                    if pill_button(ui, label, self.log_severity == sev, col) {
                        self.log_severity = sev;
                        self.filter_dirty = true;
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "{} / {} lines  ·  {}",
                            self.filtered_indices.len(),
                            self.log_store.lines.len(),
                            ellide_start(&self.log_store.source_label, 38)
                        ))
                        .monospace()
                        .size(11.5)
                        .color(TEXT_MUTED),
                    );
                });
            });
        });

        // Dual-layer clickable 24-Bucket Error-Spike Timeline
        let row_height = 20.0_f32;
        ui.add_space(10.0);
        elevated_card(ui, BG_CARD, BORDER_SUBTLE, 12.0, egui::Margin::symmetric(14.0, 10.0), |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("ERROR SPIKE TIMELINE · click any bar to jump").size(11.0).strong().color(TEXT_MUTED));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(egui::RichText::new(format!("{} Warnings", self.log_store.warn_count)).monospace().size(11.5).color(AMBER));
                    ui.label(egui::RichText::new(format!("{} Errors", self.log_store.error_count)).monospace().size(11.5).color(ROSE));
                });
            });
            ui.add_space(5.0);
            let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 42.0), egui::Sense::click());
            ui.painter().rect_filled(rect, 6.0, BG_OLED);
            let max_b = *self.log_store.error_buckets.iter().max().unwrap_or(&1).max(&1) as f32;
            let col_w = rect.width() / 24.0;
            let hovered_bucket = resp
                .hover_pos()
                .map(|p| (((p.x - rect.left()) / col_w) as usize).min(23));

            for (i, &count) in self.log_store.error_buckets.iter().enumerate() {
                let x0 = rect.left() + i as f32 * col_w + 3.0;
                let x1 = rect.left() + (i + 1) as f32 * col_w - 3.0;
                let is_hov = hovered_bucket == Some(i);
                if count > 0 {
                    let h = ((count as f32 / max_b) * (rect.height() - 8.0)).max(6.0);
                    let bar = egui::Rect::from_min_max(
                        egui::pos2(x0, rect.bottom() - h - 3.0),
                        egui::pos2(x1, rect.bottom() - 3.0),
                    );
                    let col = if is_hov { ROSE.gamma_multiply(1.2) } else { ROSE };
                    ui.painter().rect_filled(bar, 3.0, col);
                } else {
                    let base = egui::Rect::from_min_max(
                        egui::pos2(x0, rect.bottom() - 6.0),
                        egui::pos2(x1, rect.bottom() - 3.0),
                    );
                    let col = if is_hov { AMBER.gamma_multiply(0.55) } else { BORDER_SUBTLE };
                    ui.painter().rect_filled(base, 1.5, col);
                }
            }

            if let Some(b) = hovered_bucket {
                let start_line = self.log_store.bucket_start_index(b) + 1;
                let cnt = self.log_store.error_buckets[b];
                resp.clone().on_hover_text(format!("Bucket #{}/24 · ~Line {start_line} · {cnt} errors", b + 1));
            }

            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let bucket = (((pos.x - rect.left()) / col_w) as usize).min(23);
                    let target_raw_idx = self.log_store.bucket_start_index(bucket);
                    let target_row = self
                        .filtered_indices
                        .iter()
                        .position(|&idx| idx >= target_raw_idx)
                        .unwrap_or(0);
                    self.pending_scroll_offset = Some(target_row as f32 * row_height);
                    self.push_toast(
                        format!("Jumped to bucket #{} (row {})", bucket + 1, target_row + 1),
                        CYAN,
                    );
                }
            }
        });

        if !self.log_store.top_errors.is_empty() {
            ui.add_space(8.0);
            egui::CollapsingHeader::new(
                egui::RichText::new("Deduplicated Root-Cause Signatures").strong().color(ACCENT),
            )
            .default_open(true)
            .show(ui, |ui| {
                for (sig, count) in &self.log_store.top_errors {
                    ui.horizontal(|ui| {
                        status_badge(ui, &format!("{count}x"), ROSE);
                        ui.monospace(sig);
                    });
                }
            });
        }

        // Virtualized 60 FPS Log Stream
        ui.add_space(8.0);
        let total_rows = self.filtered_indices.len();
        elevated_card(ui, BG_CARD, BORDER_SUBTLE, 12.0, egui::Margin::same(8.0), |ui| {
            let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]);
            if let Some(offset) = self.pending_scroll_offset.take() {
                scroll = scroll.vertical_scroll_offset(offset);
            }
            scroll.show_rows(ui, row_height, total_rows, |ui, row_range| {
                for row_idx in row_range {
                    let line = &self.log_store.lines[self.filtered_indices[row_idx]];
                    let color = match line.level {
                        Severity::Error => ROSE,
                        Severity::Warn => AMBER,
                        _ => egui::Color32::from_rgb(206, 212, 228),
                    };
                    let display = logs::format_log_text(&line.text, self.pretty_json);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(format!("{:>5}", line.line_no))
                                .monospace()
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(display).monospace().size(12.5).color(color),
                            )
                            .truncate(),
                        );
                    });
                }
            });
        });
    }

    fn ui_preflight(&mut self, ui: &mut egui::Ui) {
        ui.label(egui::RichText::new("Pre-Flight Infra & CI Linter").size(22.0).strong());
        ui.label(
            egui::RichText::new("Scans Terraform, Kubernetes YAML, GitHub/Azure CI pipelines & Dockerfiles.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(12.0);

        elevated_card(ui, BG_CARD, BORDER_SUBTLE, 12.0, egui::Margin::same(12.0), |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Directory").color(TEXT_MUTED));
                ui.add_sized([420.0, 28.0], egui::TextEdit::singleline(&mut self.scan_path_input));
                if primary_button(ui, "Run Scan") && !self.is_busy {
                    self.spawn_preflight_scan(self.scan_path_input.trim().to_string());
                }
            });
        });

        let high = self.findings.iter().filter(|f| f.risk == Risk::High).count();
        let med = self.findings.iter().filter(|f| f.risk == Risk::Medium).count();
        let low = self.findings.iter().filter(|f| f.risk == Risk::Low).count();

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            stat_card(ui, "HIGH RISK", &high.to_string(), if high > 0 { ROSE } else { EMERALD });
            stat_card(ui, "MEDIUM RISK", &med.to_string(), if med > 0 { AMBER } else { EMERALD });
            stat_card(ui, "LOW / OPS", &low.to_string(), CYAN);
        });

        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if pill_button(ui, "All Findings", self.preflight_filter.is_none(), ACCENT) {
                self.preflight_filter = None;
            }
            if pill_button(ui, "High", self.preflight_filter == Some(Risk::High), ROSE) {
                self.preflight_filter = Some(Risk::High);
            }
            if pill_button(ui, "Medium", self.preflight_filter == Some(Risk::Medium), AMBER) {
                self.preflight_filter = Some(Risk::Medium);
            }
            if pill_button(ui, "Low", self.preflight_filter == Some(Risk::Low), CYAN) {
                self.preflight_filter = Some(Risk::Low);
            }
        });
        ui.add_space(12.0);

        if self.findings.is_empty() {
            elevated_card(ui, BG_CARD, BORDER_SUBTLE, 14.0, egui::Margin::same(28.0), |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.label(egui::RichText::new("Clean slate — no findings yet").size(16.0).strong().color(EMERALD));
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new("Tip: Run `opsdeck-tui --preflight ./repo` in CI to fail builds on HIGH findings.")
                            .color(TEXT_MUTED),
                    );
                });
            });
            return;
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for f in &self.findings {
                    if let Some(ref want) = self.preflight_filter {
                        if &f.risk != want {
                            continue;
                        }
                    }
                    let (tag, color) = match f.risk {
                        Risk::High => ("HIGH", ROSE),
                        Risk::Medium => ("MED", AMBER),
                        Risk::Low => ("LOW", CYAN),
                    };
                    elevated_card(
                        ui,
                        BG_CARD,
                        color.gamma_multiply(0.35),
                        10.0,
                        egui::Margin::symmetric(14.0, 11.0),
                        |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                status_badge(ui, &format!("{tag} · {}", f.rule), color);
                                ui.label(egui::RichText::new(&f.message).strong());
                            });
                            ui.add_space(5.0);
                            ui.label(
                                egui::RichText::new(format!("{}:{}", ellide_start(&f.file, 68), f.line))
                                    .monospace()
                                    .size(11.5)
                                    .color(TEXT_MUTED),
                            );
                        },
                    );
                    ui.add_space(8.0);
                }
            });
    }

    fn ui_drills(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("On-Call Chaos & Break-Fix Simulator").size(22.0).strong());
            if let Some(started) = self.drill_started {
                let secs = started.elapsed().as_secs();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    status_badge(ui, &format!("MTTR  {:02}:{:02}", secs / 60, secs % 60), ROSE);
                });
            }
        });
        ui.label(
            egui::RichText::new("Practice Linux & Docker incident response locally with persistent personal-best MTTR tracking.")
                .size(12.5)
                .color(TEXT_MUTED),
        );
        ui.add_space(14.0);

        ui.horizontal_wrapped(|ui| {
            for (idx, sc) in self.scenarios.iter().enumerate() {
                let active = self.selected_drill == idx;
                let best_tag = self
                    .scores
                    .get(sc.id)
                    .map(|s| format!(" · Best {s}s"))
                    .unwrap_or_default();
                if pill_button(ui, &format!("{}{best_tag}", sc.title), active, ACCENT) {
                    self.selected_drill = idx;
                    self.hint_level = 0;
                }
            }
        });

        ui.add_space(14.0);
        let sc = self.scenarios[self.selected_drill].clone();
        let is_running = self.active_drill_id.as_deref() == Some(sc.id);

        elevated_card(
            ui,
            BG_CARD,
            if is_running { ROSE.gamma_multiply(0.6) } else { BORDER_SUBTLE },
            14.0,
            egui::Margin::same(22.0),
            |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(sc.title).size(18.0).strong());
                    ui.add_space(8.0);
                    status_badge(ui, sc.category, CYAN);
                    if let Some(&best) = self.scores.get(sc.id) {
                        status_badge(ui, &format!("BEST MTTR: {best}s"), EMERALD);
                    }
                    if is_running {
                        status_badge(ui, "INCIDENT ACTIVE", ROSE);
                    }
                });
                ui.add_space(8.0);
                ui.label(egui::RichText::new(sc.symptom).size(14.0));
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Target:").color(TEXT_MUTED));
                    ui.label(egui::RichText::new(sc.workspace).monospace().color(ACCENT));
                    if pill_button(ui, "Copy command", false, CYAN) {
                        let cmd = if sc.workspace.starts_with('/') {
                            format!("cd {}", sc.workspace)
                        } else {
                            sc.workspace.to_string()
                        };
                        ui.output_mut(|o| o.copied_text = cmd.clone());
                        self.push_toast(format!("Copied: {cmd}"), CYAN);
                    }
                });

                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    if primary_button(ui, "Start Incident") {
                        match drills::start_drill(sc.id) {
                            Ok(msg) => {
                                self.active_drill_id = Some(sc.id.to_string());
                                self.drill_started = Some(Instant::now());
                                self.drill_feedback = msg;
                                self.hint_level = 0;
                            }
                            Err(e) => self.drill_feedback = e,
                        }
                    }
                    if pill_button(ui, "Verify Fix", true, EMERALD) {
                        match drills::verify_drill(sc.id) {
                            Ok(msg) => {
                                let elapsed = self.drill_started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
                                let (best, is_new) = drills::record_score(sc.id, elapsed);
                                self.scores = drills::load_scores();
                                let tag = if is_new { "NEW PERSONAL BEST!" } else { "Personal best" };
                                self.drill_feedback = format!("{msg} (MTTR: {elapsed}s · {tag}: {best}s)");
                                self.drill_started = None;
                                self.active_drill_id = None;
                            }
                            Err(e) => self.drill_feedback = e,
                        }
                    }
                    if pill_button(ui, &format!("Reveal Hint ({}/3)", self.hint_level), false, AMBER) {
                        self.hint_level = (self.hint_level + 1).min(3);
                    }
                });

                ui.add_space(16.0);
                let fb_color = if self.drill_feedback.starts_with("PASS") {
                    EMERALD
                } else if self.drill_feedback.contains("Still") || self.drill_feedback.contains("still") {
                    ROSE
                } else {
                    CYAN
                };
                egui::Frame::none()
                    .fill(BG_OLED)
                    .stroke(egui::Stroke::new(1.0_f32, fb_color.gamma_multiply(0.45)))
                    .rounding(10.0_f32)
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new(&self.drill_feedback).color(fb_color));
                    });

                if self.hint_level > 0 {
                    ui.add_space(12.0);
                    let hints = [
                        ("1 · Networking", sc.hint_networking),
                        ("2 · Permissions", sc.hint_permissions),
                        ("3 · Capacity / Config", sc.hint_capacity_config),
                    ];
                    for (i, (label, text)) in hints.iter().enumerate() {
                        if (i as u8) < self.hint_level {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(*label).strong().color(AMBER));
                                ui.label(egui::RichText::new(*text).color(TEXT_PRIMARY));
                            });
                        }
                    }
                }
            },
        );
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        vsync: true,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([960.0, 620.0]),
        ..Default::default()
    };
    eframe::run_native("OpsDeck", options, Box::new(|cc| Ok(Box::new(OpsDeckApp::new(cc)))))
}
