use crossterm::event::{self, Event, KeyCode, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use opsdeck::drills::{self, DrillScenario};
use opsdeck::logs::{self, LogStore, Severity};
use opsdeck::preflight::{self, Finding, Risk};
use opsdeck::triage::{self, Workload};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, List, ListItem, ListState, Paragraph, Sparkline, Tabs, Wrap};
use ratatui::{Frame, Terminal};
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

const VIOLET: Color = Color::Rgb(168, 85, 247);
const CYAN: Color = Color::Rgb(56, 189, 248);
const EMERALD: Color = Color::Rgb(52, 211, 153);
const AMBER: Color = Color::Rgb(251, 191, 36);
const ROSE: Color = Color::Rgb(251, 113, 133);
const MUTED: Color = Color::Rgb(142, 146, 168);

enum WorkerMsg {
    TriageDone(Vec<Workload>, String),
    LogsDone(String, String),
    PreflightDone(Vec<Finding>, String),
    Error(String),
}

struct TuiApp {
    tab: usize, // 0=Triage, 1=Logs, 2=Preflight, 3=Drills
    status: String,
    tx: Sender<WorkerMsg>,
    rx: Receiver<WorkerMsg>,

    // Triage
    workloads: Vec<Workload>,
    triage_summary: String,
    triage_state: ListState,

    // Logs
    log_store: LogStore,
    log_severity: Severity,
    log_scroll: u16,

    // Preflight
    scan_dir: String,
    findings: Vec<Finding>,
    preflight_state: ListState,

    // Drills
    scenarios: Vec<DrillScenario>,
    drill_state: ListState,
    active_drill_id: Option<String>,
    drill_started: Option<Instant>,
    drill_feedback: String,
    hint_level: u8,
}

impl TuiApp {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        let mut log_store = LogStore::default();
        log_store.load_text("Sample Outage (payments-api)", &logs::sample_incident_log());
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".into());

        let mut drill_state = ListState::default();
        drill_state.select(Some(0));

        let mut app = Self {
            tab: 0,
            status: "Scanning local targets...".into(),
            tx,
            rx,
            workloads: Vec::new(),
            triage_summary: "Connecting to Docker, K8s & systemd...".into(),
            triage_state: ListState::default(),
            log_store,
            log_severity: Severity::All,
            log_scroll: 0,
            scan_dir: cwd,
            findings: Vec::new(),
            preflight_state: ListState::default(),
            scenarios: drills::all_scenarios(),
            drill_state,
            active_drill_id: None,
            drill_started: None,
            drill_feedback: "Press [Enter] to start incident, [v] to verify fix, [h] for next hint.".into(),
            hint_level: 0,
        };
        app.spawn_triage();
        app
    }

    fn spawn_triage(&mut self) {
        self.status = "Refreshing live workloads...".into();
        let tx = self.tx.clone();
        thread::spawn(move || {
            let (w, s) = triage::scan_all();
            let _ = tx.send(WorkerMsg::TriageDone(w, s));
        });
    }

    fn spawn_preflight(&mut self) {
        let dir = self.scan_dir.clone();
        self.status = format!("Scanning {dir}...");
        let tx = self.tx.clone();
        thread::spawn(move || match preflight::scan_dir(&dir) {
            Ok(f) => {
                let msg = format!("Preflight found {} issues in {dir}", f.len());
                let _ = tx.send(WorkerMsg::PreflightDone(f, msg));
            }
            Err(e) => {
                let _ = tx.send(WorkerMsg::Error(e));
            }
        });
    }

    fn spawn_fetch_logs(&mut self, w: Workload) {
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

    fn poll_worker(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                WorkerMsg::TriageDone(w, s) => {
                    self.workloads = w;
                    self.triage_summary = s;
                    if !self.workloads.is_empty() && self.triage_state.selected().is_none() {
                        self.triage_state.select(Some(0));
                    }
                    self.status = "Live targets synced".into();
                }
                WorkerMsg::LogsDone(label, text) => {
                    self.log_store.load_text(label.clone(), &text);
                    self.log_scroll = 0;
                    self.tab = 1;
                    self.status = format!("Loaded logs: {label}");
                }
                WorkerMsg::PreflightDone(f, msg) => {
                    self.findings = f;
                    if !self.findings.is_empty() {
                        self.preflight_state.select(Some(0));
                    }
                    self.status = msg;
                }
                WorkerMsg::Error(e) => self.status = e,
            }
        }
    }

    fn step_list(state: &mut ListState, len: usize, delta: isize) {
        if len == 0 {
            state.select(None);
            return;
        }
        let cur = state.selected().unwrap_or(0) as isize;
        let next = (cur + delta).clamp(0, (len - 1) as isize) as usize;
        state.select(Some(next));
    }

    fn handle_key(&mut self, code: KeyCode) -> bool {
        match code {
            KeyCode::Char('q') => return true,
            KeyCode::Char('1') => self.tab = 0,
            KeyCode::Char('2') => self.tab = 1,
            KeyCode::Char('3') => self.tab = 2,
            KeyCode::Char('4') => self.tab = 3,
            KeyCode::Tab => self.tab = (self.tab + 1) % 4,
            KeyCode::BackTab => self.tab = (self.tab + 3) % 4,
            _ => match self.tab {
                0 => match code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        Self::step_list(&mut self.triage_state, self.workloads.len(), 1);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        Self::step_list(&mut self.triage_state, self.workloads.len(), -1);
                    }
                    KeyCode::Char('r') => self.spawn_triage(),
                    KeyCode::Char('d') => {
                        self.workloads = triage::demo_workloads();
                        self.triage_state.select(Some(0));
                        self.triage_summary = "Demo Cluster loaded (press Enter to inspect logs)".into();
                    }
                    KeyCode::Enter => {
                        if let Some(i) = self.triage_state.selected() {
                            if let Some(w) = self.workloads.get(i).cloned() {
                                self.spawn_fetch_logs(w);
                            }
                        }
                    }
                    _ => {}
                },
                1 => match code {
                    KeyCode::Down | KeyCode::Char('j') => self.log_scroll = self.log_scroll.saturating_add(1),
                    KeyCode::Up | KeyCode::Char('k') => self.log_scroll = self.log_scroll.saturating_sub(1),
                    KeyCode::PageDown => self.log_scroll = self.log_scroll.saturating_add(15),
                    KeyCode::PageUp => self.log_scroll = self.log_scroll.saturating_sub(15),
                    KeyCode::Char('f') => {
                        self.log_severity = match self.log_severity {
                            Severity::All => Severity::Error,
                            Severity::Error => Severity::Warn,
                            Severity::Warn => Severity::Info,
                            Severity::Info => Severity::All,
                        };
                        self.log_scroll = 0;
                    }
                    KeyCode::Char('e') => match self.log_store.export_rca_markdown() {
                        Ok(p) => self.status = format!("Exported RCA -> {}", p.display()),
                        Err(e) => self.status = e,
                    },
                    _ => {}
                },
                2 => match code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        Self::step_list(&mut self.preflight_state, self.findings.len(), 1);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        Self::step_list(&mut self.preflight_state, self.findings.len(), -1);
                    }
                    KeyCode::Char('s') | KeyCode::Enter => self.spawn_preflight(),
                    _ => {}
                },
                3 => match code {
                    KeyCode::Down | KeyCode::Char('j') => {
                        Self::step_list(&mut self.drill_state, self.scenarios.len(), 1);
                        self.hint_level = 0;
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        Self::step_list(&mut self.drill_state, self.scenarios.len(), -1);
                        self.hint_level = 0;
                    }
                    KeyCode::Enter => {
                        if let Some(i) = self.drill_state.selected() {
                            let id = self.scenarios[i].id;
                            match drills::start_drill(id) {
                                Ok(msg) => {
                                    self.active_drill_id = Some(id.to_string());
                                    self.drill_started = Some(Instant::now());
                                    self.drill_feedback = msg;
                                    self.hint_level = 0;
                                }
                                Err(e) => self.drill_feedback = e,
                            }
                        }
                    }
                    KeyCode::Char('v') => {
                        if let Some(i) = self.drill_state.selected() {
                            let id = self.scenarios[i].id;
                            match drills::verify_drill(id) {
                                Ok(msg) => {
                                    let secs = self.drill_started.map(|s| s.elapsed().as_secs()).unwrap_or(0);
                                    self.drill_feedback = format!("{msg} (MTTR: {secs}s)");
                                    self.drill_started = None;
                                    self.active_drill_id = None;
                                }
                                Err(e) => self.drill_feedback = e,
                            }
                        }
                    }
                    KeyCode::Char('h') => self.hint_level = (self.hint_level + 1).min(3),
                    _ => {}
                },
                _ => {}
            },
        }
        false
    }

    fn draw(&mut self, f: &mut Frame) {
        let chunks = Layout::default()
            .direction(Direction::Vertical)
            .constraints([
                Constraint::Length(3),
                Constraint::Min(8),
                Constraint::Length(2),
            ])
            .split(f.area());

        // Top Navigation Bar
        let titles = vec![" 1: Triage ", " 2: Logs & RCA ", " 3: Preflight ", " 4: Drills "];
        let tabs = Tabs::new(titles)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Style::default().fg(Color::DarkGray))
                    .title(Span::styled(
                        " OpsDeck TUI · SRE Workbench ",
                        Style::default().fg(VIOLET).add_modifier(Modifier::BOLD),
                    )),
            )
            .select(self.tab)
            .style(Style::default().fg(MUTED))
            .highlight_style(Style::default().fg(CYAN).add_modifier(Modifier::BOLD));
        f.render_widget(tabs, chunks[0]);

        // Active Module View
        match self.tab {
            0 => self.draw_triage(f, chunks[1]),
            1 => self.draw_logs(f, chunks[1]),
            2 => self.draw_preflight(f, chunks[1]),
            _ => self.draw_drills(f, chunks[1]),
        }

        // Bottom Keybind + Status Bar
        let keys = match self.tab {
            0 => "[j/k] Move  [Enter] Inspect Logs  [r] Refresh  [d] Demo Cluster  [1-4/Tab] Switch  [q] Quit",
            1 => "[j/k/PgUp/PgDn] Scroll  [f] Cycle Severity  [e] Export RCA MD  [1-4/Tab] Switch  [q] Quit",
            2 => "[j/k] Move  [s/Enter] Scan Current Dir  [1-4/Tab] Switch  [q] Quit",
            _ => "[j/k] Select  [Enter] Start Incident  [v] Verify Fix  [h] Hint  [1-4/Tab] Switch  [q] Quit",
        };
        let footer = Paragraph::new(vec![
            Line::from(Span::styled(format!(" {}", self.status), Style::default().fg(CYAN))),
            Line::from(Span::styled(format!(" {keys}"), Style::default().fg(MUTED))),
        ]);
        f.render_widget(footer, chunks[2]);
    }

    fn draw_triage(&mut self, f: &mut Frame, area: ratatui::layout::Rect) {
        let items: Vec<ListItem> = if self.workloads.is_empty() {
            vec![ListItem::new(
                " No live Docker/K8s/systemd workloads found. Press [d] to load Demo Cluster or [r] to refresh.",
            )]
        } else {
            self.workloads
                .iter()
                .map(|w| {
                    let (badge, col) = if w.healthy { ("OK  ", EMERALD) } else { ("FAIL", ROSE) };
                    ListItem::new(Line::from(vec![
                        Span::styled(format!(" [{badge}] "), Style::default().fg(col).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{:<24} ", w.name), Style::default().fg(Color::White)),
                        Span::styled(format!("{}/{:<10} ", w.source, w.namespace), Style::default().fg(CYAN)),
                        Span::styled(format!("{} · {}", w.status, w.detail), Style::default().fg(MUTED)),
                    ]))
                })
                .collect()
        };

        let list = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Triage — {} ", self.triage_summary)),
            )
            .highlight_style(Style::default().bg(Color::Rgb(35, 27, 54)).add_modifier(Modifier::BOLD))
            .highlight_symbol("▸ ");

        f.render_stateful_widget(list, area, &mut self.triage_state);
    }

    fn draw_logs(&mut self, f: &mut Frame, area: ratatui::layout::Rect) {
        let sub = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(4), Constraint::Min(6)])
            .split(area);

        let spark_data: Vec<u64> = self.log_store.error_buckets.iter().map(|&c| c as u64).collect();
        let spark = Sparkline::default()
            .block(Block::default().borders(Borders::ALL).title(format!(
                " Error Spike Timeline — Errors: {} | Warns: {} | Filter: {:?} ",
                self.log_store.error_count, self.log_store.warn_count, self.log_severity
            )))
            .data(&spark_data)
            .style(Style::default().fg(ROSE));
        f.render_widget(spark, sub[0]);

        let filtered = self.log_store.filtered(self.log_severity, "");
        let lines: Vec<Line> = filtered
            .iter()
            .map(|l| {
                let col = match l.level {
                    Severity::Error => ROSE,
                    Severity::Warn => AMBER,
                    _ => Color::Gray,
                };
                Line::from(vec![
                    Span::styled(format!("{:>4} ", l.line_no), Style::default().fg(MUTED)),
                    Span::styled(l.text.clone(), Style::default().fg(col)),
                ])
            })
            .collect();

        let body = Paragraph::new(lines)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" {} ({} lines) ", self.log_store.source_label, filtered.len())),
            )
            .scroll((self.log_scroll, 0));
        f.render_widget(body, sub[1]);
    }

    fn draw_preflight(&mut self, f: &mut Frame, area: ratatui::layout::Rect) {
        let items: Vec<ListItem> = if self.findings.is_empty() {
            vec![ListItem::new(format!(
                " Press [s] or [Enter] to scan `{}` for Terraform, K8s YAML & Dockerfile risks.",
                self.scan_dir
            ))]
        } else {
            self.findings
                .iter()
                .map(|finding| {
                    let (tag, col) = match finding.risk {
                        Risk::High => ("HIGH", ROSE),
                        Risk::Medium => ("MED ", AMBER),
                        Risk::Low => ("LOW ", CYAN),
                    };
                    ListItem::new(Line::from(vec![
                        Span::styled(format!(" [{tag}] "), Style::default().fg(col).add_modifier(Modifier::BOLD)),
                        Span::styled(format!("{:<11} ", finding.rule), Style::default().fg(VIOLET)),
                        Span::raw(format!("{}  ", finding.message)),
                        Span::styled(format!("({}:{})", finding.file, finding.line), Style::default().fg(MUTED)),
                    ]))
                })
                .collect()
        };

        let list = List::new(items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(format!(" Preflight Linter — Target: {} ", self.scan_dir)),
            )
            .highlight_style(Style::default().bg(Color::Rgb(35, 27, 54)).add_modifier(Modifier::BOLD))
            .highlight_symbol("▸ ");
        f.render_stateful_widget(list, area, &mut self.preflight_state);
    }

    fn draw_drills(&mut self, f: &mut Frame, area: ratatui::layout::Rect) {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(36), Constraint::Percentage(64)])
            .split(area);

        let items: Vec<ListItem> = self
            .scenarios
            .iter()
            .map(|sc| {
                let active = self.active_drill_id.as_deref() == Some(sc.id);
                let mark = if active { "● " } else { "  " };
                ListItem::new(Line::from(vec![
                    Span::styled(mark, Style::default().fg(ROSE)),
                    Span::raw(sc.title),
                    Span::styled(format!(" [{}]", sc.category), Style::default().fg(CYAN)),
                ]))
            })
            .collect();

        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title(" Scenarios "))
            .highlight_style(Style::default().bg(Color::Rgb(35, 27, 54)).add_modifier(Modifier::BOLD))
            .highlight_symbol("▸ ");
        f.render_stateful_widget(list, cols[0], &mut self.drill_state);

        let sel = self.drill_state.selected().unwrap_or(0);
        let sc = &self.scenarios[sel];
        let mttr_line = if let Some(started) = self.drill_started {
            let s = started.elapsed().as_secs();
            Span::styled(
                format!("LIVE MTTR: {:02}:{:02}", s / 60, s % 60),
                Style::default().fg(ROSE).add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled("Timer idle", Style::default().fg(MUTED))
        };

        let mut lines = vec![
            Line::from(vec![
                Span::styled(sc.title, Style::default().fg(Color::White).add_modifier(Modifier::BOLD)),
                Span::raw("   "),
                mttr_line,
            ]),
            Line::from(""),
            Line::from(vec![
                Span::styled("Symptom: ", Style::default().fg(AMBER)),
                Span::raw(sc.symptom),
            ]),
            Line::from(vec![
                Span::styled("Workspace: ", Style::default().fg(CYAN)),
                Span::raw(sc.workspace),
            ]),
            Line::from(""),
            Line::from(Span::styled(
                self.drill_feedback.clone(),
                Style::default().fg(if self.drill_feedback.starts_with("PASS") { EMERALD } else { VIOLET }),
            )),
        ];

        if self.hint_level >= 1 {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Hint 1 (Networking): {}", sc.hint_networking),
                Style::default().fg(AMBER),
            )));
        }
        if self.hint_level >= 2 {
            lines.push(Line::from(Span::styled(
                format!("Hint 2 (Permissions): {}", sc.hint_permissions),
                Style::default().fg(AMBER),
            )));
        }
        if self.hint_level >= 3 {
            lines.push(Line::from(Span::styled(
                format!("Hint 3 (Capacity/Config): {}", sc.hint_capacity_config),
                Style::default().fg(AMBER),
            )));
        }

        let details = Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .block(Block::default().borders(Borders::ALL).title(" Incident Console "));
        f.render_widget(details, cols[1]);
    }
}

fn main() -> io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let mut app = TuiApp::new();
    let res = loop {
        app.poll_worker();
        terminal.draw(|f| app.draw(f))?;

        if event::poll(Duration::from_millis(80))? {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press && app.handle_key(key.code) {
                    break Ok(());
                }
            }
        }
    };

    disable_raw_mode()?;
    execute!(terminal.backend_mut(), LeaveAlternateScreen)?;
    terminal.show_cursor()?;
    res
}
