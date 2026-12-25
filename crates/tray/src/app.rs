//! The tray app: one Slint event loop runs the tray icon (tray-icon, whose window shares the loop's thread), the
//! flyout and the settings window. Everything the app knows is in [`App`], on that thread; work that waits on the OS
//! or the network (the sweep, limit checks, planning, typing, raising) runs on threads of its own and hands its result
//! back with [`act`].
//!
//! What it does, as the GNOME extension does:
//! - shows the sessions the hook records, refreshed when the state dir changes;
//! - sweeps on a timer for what no hook reports: dead sessions (removed), Monitor scripts and background shells;
//! - keeps usage limits current: Codex accounts with a working session on a timer, once more when they stop, any
//!   account with no limits known when it opens a session, every account on the optional timer, and on demand;
//! - resumes sessions after a usage limit: plans them (the alarm button, or the setting), and types `continue` into
//!   those that no `resume-wait` hook wakes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use notify::{RecursiveMode, Watcher};
use serde_json::Value;
use sessions_core::limits::{self, level, window_name, AccountLimits, Level, WEEK};
use sessions_core::resume::{self, Action, Plan};
use sessions_core::session::{self, load_sessions, now, remove_session, set_muted, state_dir, sweep_temporary, Session};
use sessions_core::settings::{self, account_key, Settings};
use sessions_core::sweep;
use sessions_core::view::{self, age, clock, AgentView, Light};
use sessions_core::wiring::{config_dirs, dir_agent, HOOK};
use sessions_core::{Agent, State};
use sessions_platform::fetch;
use sessions_platform::process::{Background, Table};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use crate::icon::{self, Cell, Taskbar};
use crate::ui::{AccountRow, Flyout, Row, SettingsWindow};

const TITLE: &str = "Claude & Codex Sessions";
/// An account: its agent and id.
type Key = (Agent, String);

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app, on the event loop's thread: now when called there and the app is free, else as soon as it is.
/// Threads hand their results back through this.
fn act(f: impl FnOnce(&mut App) + Send + 'static) {
    // the app lives on the event loop's thread: from any other, or while it is busy, it goes through the loop
    let pending = APP.with(|cell| match cell.try_borrow_mut() {
        Ok(mut app) => match app.as_mut() {
            Some(app) => {
                f(app);
                None
            }
            None => Some(f),
        },
        Err(_) => Some(f),
    });
    if let Some(f) = pending {
        let _ = slint::invoke_from_event_loop(move || act(f));
    }
}

/// Runs `work` on a thread of its own.
fn background(work: impl FnOnce() + Send + 'static) {
    std::thread::spawn(work);
}

fn notify(body: String) {
    background(move || sessions_platform::notify(TITLE, &body));
}

/// What the sweep found, from its thread.
struct Swept {
    sessions: Vec<Session>,
    /// sessions with a `resume-wait` hook waiting under their process, to wake them
    hook_waits: HashSet<String>,
    /// accounts' config dirs, from their sessions' environment (CLAUDE_CONFIG_DIR, CODEX_HOME)
    dirs: HashMap<Key, PathBuf>,
}

/// Reads the sessions and checks each against the processes: a session whose process is gone is removed (its file,
/// mute and plan), and a done or idle Claude session still running a Monitor script or a background shell shows as
/// such.
fn sweep(dir: &Path) -> Swept {
    let mut sessions = load_sessions(dir);
    let mut hook_waits = HashSet::new();
    let mut dirs = HashMap::new();
    let plans = resume::read_plans(dir);
    if let Some(mut table) = Table::new() {
        let time = now();
        let mut opened = HashMap::new();
        sessions.retain(|s| {
            let alive = sweep::alive(s, &mut table, time, &mut opened);
            if !alive {
                remove_session(dir, &s.session);
            }
            alive
        });
        for s in &mut sessions {
            if s.agent == Agent::Claude && matches!(s.state, State::Done | State::Idle) && s.pid > 0 {
                match table.background_work(s.pid) {
                    Some(Background::Monitor) => s.state = State::Monitor,
                    Some(Background::Shell) => s.state = State::Shell,
                    None => {}
                }
            }
            if (s.state == State::Limited || plans.contains_key(&s.session)) && s.pid > 0 && table.runs_below(s.pid, "resume-wait") {
                hook_waits.insert(s.session.clone());
            }
            let key = (s.agent, s.account.clone());
            let variable = match s.agent {
                Agent::Claude => "CLAUDE_CONFIG_DIR",
                Agent::Codex => "CODEX_HOME",
            };
            let pid = if s.pid > 0 { s.pid } else { s.host };
            if !dirs.contains_key(&key) && pid > 0 {
                if let Some(path) = table.env(pid, variable) {
                    dirs.insert(key, PathBuf::from(path));
                }
            }
        }
    }
    session::sort(&mut sessions);
    for d in [dir.to_path_buf(), limits::limits_dir(dir), resume::resume_dir(dir)] {
        sweep_temporary(&d);
    }
    Swept { sessions, hook_waits, dirs }
}

/// An account's config dir: the one its sessions run with, else `~/.<agent>-<id>` (`~/.<agent>` for default), the
/// names the hook takes account ids from.
fn account_dir(dirs: &HashMap<Key, PathBuf>, agent: Agent, account: &str) -> PathBuf {
    if let Some(dir) = dirs.get(&(agent, account.to_string())) {
        return dir.clone();
    }
    let home = dirs::home_dir().unwrap_or_default();
    if account == "default" { home.join(format!(".{}", agent.name())) } else { home.join(format!(".{}-{account}", agent.name())) }
}

fn key_text((agent, account): &Key) -> String {
    format!("{}/{account}", agent.name())
}

fn key_from(text: &str) -> Option<Key> {
    let (agent, account) = text.split_once('/')?;
    Some((Agent::from_name(agent)?, account.to_string()))
}

struct Timers {
    sweep: Timer,
    codex: Timer,
    check: Timer,
    pulse: Timer,
}

/// Where the flyout opens: by the icon that was clicked (physical pixels), or in the corner of the work area.
#[derive(Clone, Copy, Debug)]
struct Anchor {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

struct App {
    dir: PathBuf,
    settings: Settings,
    settings_modified: Option<SystemTime>,
    sessions: Vec<Session>,
    hook_waits: HashSet<String>,
    dirs: HashMap<Key, PathBuf>,
    limits: BTreeMap<Key, AccountLimits>,
    plans: BTreeMap<String, Plan>,
    /// accounts whose limits are being asked for, and those of them whose refresh button asked
    checking: HashSet<Key>,
    told: HashSet<Key>,
    /// Codex accounts with a working session, and accounts with any session, at the last sweep
    working: HashSet<Key>,
    open: HashSet<Key>,
    /// when limits were last asked for, for those still unknown when the flyout opens
    polled: Option<Instant>,
    planning: HashSet<String>,
    auto_planned: HashMap<String, u64>,
    waking: HashSet<String>,
    sweeping: bool,
    sweep_again: bool,
    tray: Option<TrayIcon>,
    icon_drawn: Option<(Vec<Cell>, bool)>,
    tooltip: String,
    pulse_dim: bool,
    taskbar: Taskbar,
    flyout: Flyout,
    flyout_events: bool,
    shown_at: Option<Instant>,
    hidden_at: Option<Instant>,
    anchor: Option<Anchor>,
    settings_window: Option<SettingsWindow>,
    /// the accounts the settings window lists, to refill it when a sweep finds others
    listed: Vec<(Agent, Vec<(String, String)>)>,
    hook_status: String,
    timers: Timers,
}

impl App {
    fn new(flyout: Flyout) -> App {
        let dir = state_dir();
        for d in [dir.clone(), limits::limits_dir(&dir), resume::resume_dir(&dir)] {
            let _ = std::fs::create_dir_all(d);
        }
        App {
            settings: Settings::load(),
            settings_modified: modified(&settings::settings_path()),
            dir,
            sessions: Vec::new(),
            hook_waits: HashSet::new(),
            dirs: HashMap::new(),
            limits: BTreeMap::new(),
            plans: BTreeMap::new(),
            checking: HashSet::new(),
            told: HashSet::new(),
            working: HashSet::new(),
            open: HashSet::new(),
            polled: None,
            planning: HashSet::new(),
            auto_planned: HashMap::new(),
            waking: HashSet::new(),
            sweeping: false,
            sweep_again: false,
            tray: None,
            icon_drawn: None,
            tooltip: String::new(),
            pulse_dim: false,
            taskbar: if sessions_platform::light_taskbar() { Taskbar::Light } else { Taskbar::Dark },
            flyout,
            flyout_events: false,
            shown_at: None,
            hidden_at: None,
            anchor: None,
            settings_window: None,
            listed: Vec::new(),
            hook_status: String::new(),
            timers: Timers { sweep: Timer::default(), codex: Timer::default(), check: Timer::default(), pulse: Timer::default() },
        }
    }

    // ---- reading the state ----

    /// Sweeps on a thread; a sweep asked for while one runs runs after it.
    fn request_sweep(&mut self) {
        if self.sweeping {
            self.sweep_again = true;
            return;
        }
        self.sweeping = true;
        let dir = self.dir.clone();
        background(move || {
            let swept = sweep(&dir);
            act(move |app| app.swept(swept));
        });
    }

    fn swept(&mut self, swept: Swept) {
        self.sweeping = false;
        self.sessions = swept.sessions;
        self.hook_waits = swept.hook_waits;
        self.dirs.extend(swept.dirs);
        self.reload_settings_if_changed();
        // Windows switched between light and dark: the bars' fill follows
        let taskbar = if sessions_platform::light_taskbar() { Taskbar::Light } else { Taskbar::Dark };
        if taskbar != self.taskbar {
            self.taskbar = taskbar;
            self.icon_drawn = None;
        }
        let time = now();
        self.limits = limits::read_all(&self.dir, time);
        self.plans = resume::read_plans(&self.dir);

        // a Codex account's limits move only while it works: asked for on the timer then, and once more when it
        // stops, for what its last turn used (Claude's status line does the same for Claude's)
        let key = |s: &Session| (s.agent, s.account.clone());
        let working: HashSet<Key> = self.sessions.iter().filter(|s| s.agent == Agent::Codex && s.state == State::Working).map(key).collect();
        let open: HashSet<Key> = self.sessions.iter().map(key).collect();
        let stopped: Vec<Key> = self.working.difference(&working).cloned().collect();
        let opened: Vec<Key> = open.difference(&self.open).cloned().collect();
        self.working = working;
        self.open = open;
        self.poll(stopped, vec![]);
        // an account just opened: ask once if nothing is known of it, so its bars show (always, with timed checks)
        let opened = if self.settings.limits_auto_check { opened } else { opened.into_iter().filter(|k| !self.limits.contains_key(k)).collect() };
        self.poll(opened, vec![]);

        self.resume();
        self.render();
        if self.settings_window.as_ref().is_some_and(|w| w.window().is_visible()) && self.accounts() != self.listed {
            self.fill_settings_window();
        }
        if std::mem::take(&mut self.sweep_again) {
            self.request_sweep();
        }
    }

    fn reload_settings_if_changed(&mut self) {
        let path = settings::settings_path();
        let modified = modified(&path);
        if modified != self.settings_modified {
            self.settings_modified = modified;
            let settings = Settings::load_from(&path);
            if settings != self.settings {
                self.settings = settings;
                self.start_timers();
                self.fill_settings_window();
            }
        }
    }

    // ---- usage limits ----

    /// Asks for the limits of the accounts given; `told`: those of a refresh button, whose failure is told. An account
    /// already being asked for is not asked again.
    fn poll(&mut self, keys: Vec<Key>, told: Vec<Key>) {
        for key in &told {
            self.told.insert(key.clone());
        }
        for key in keys.into_iter().chain(told) {
            if !self.checking.insert(key.clone()) {
                continue;
            }
            self.polled = Some(Instant::now());
            let (dir, config) = (self.dir.clone(), account_dir(&self.dirs, key.0, &key.1));
            background(move || {
                let result = fetch::refresh(&dir, key.0, &config);
                act(move |app| app.polled(key, result));
            });
        }
        self.render_flyout();
    }

    fn polled(&mut self, key: Key, result: Result<Vec<limits::Window>, String>) {
        self.checking.remove(&key);
        if self.told.remove(&key) {
            if let Err(why) = result {
                notify(format!("Can't check the usage limits of {}: {why}", self.settings.account_name(key.0, &key.1)));
            }
        }
        self.limits = limits::read_all(&self.dir, now());
        self.render();
    }

    /// The accounts with sessions and no limits known yet.
    fn unknown_limits(&self) -> Vec<Key> {
        self.open.iter().filter(|k| !self.limits.contains_key(*k)).cloned().collect()
    }

    // ---- resuming ----

    fn resume(&mut self) {
        let waits = self.hook_waits.clone();
        let actions = resume::actions(&self.sessions, &self.plans, self.settings.auto_resume, now(), &mut self.auto_planned, |s| {
            waits.contains(&s.session)
        });
        for action in actions {
            match action {
                Action::Drop(id) => {
                    resume::remove_plan(&self.dir, &id);
                    self.plans.remove(&id);
                }
                Action::Plan(id) => self.plan(&id, true),
                Action::Wake(id) => self.wake(&id),
            }
        }
    }

    /// Plans a session's resume for when its account's limit resets, with fresh limits.
    fn plan(&mut self, id: &str, auto: bool) {
        let Some(s) = self.sessions.iter().find(|s| s.session == id) else {
            return;
        };
        if !self.planning.insert(id.to_string()) {
            return;
        }
        let (dir, agent, session) = (self.dir.clone(), s.agent, s.session.clone());
        let config = account_dir(&self.dirs, s.agent, &s.account);
        let account = s.account.clone();
        background(move || {
            let windows = fetch::refresh(&dir, agent, &config)
                .ok()
                .or_else(|| limits::read(&dir, agent, &account).map(|l| l.windows))
                .unwrap_or_default();
            let _ = resume::plan(&dir, &session, &windows, auto, now());
            act(move |app| {
                app.planning.remove(&session);
                app.plans = resume::read_plans(&app.dir);
                app.render();
            });
        });
        self.render_flyout();
    }

    fn cancel(&mut self, id: &str) {
        let _ = resume::cancel(&self.dir, id, now());
        self.plans = resume::read_plans(&self.dir);
        self.render();
    }

    /// Types `continue` into a session whose resume time came and that no hook wakes, and says so.
    fn wake(&mut self, id: &str) {
        let Some(s) = self.sessions.iter().find(|s| s.session == id) else {
            return;
        };
        if !self.waking.insert(id.to_string()) {
            return;
        }
        let (dir, pid, project, session) = (self.dir.clone(), s.pid, s.project.clone(), s.session.clone());
        background(move || {
            let result = sessions_platform::type_continue(pid);
            resume::remove_plan(&dir, &session);
            match result {
                Ok(()) => sessions_platform::notify(
                    TITLE,
                    &format!("Resumed {project}: its usage limit has reset, so “continue” was typed in its terminal"),
                ),
                Err(e) => sessions_platform::notify(TITLE, &format!("Can't resume {project}: {e}")),
            }
            act(move |app| {
                app.waking.remove(&session);
                app.request_sweep();
            });
        });
    }

    // ---- drawing ----

    fn groups(&self) -> (Vec<AgentView>, usize) {
        view::groups(&self.sessions, &self.settings, &self.limits)
    }

    fn render(&mut self) {
        self.render_icon();
        self.render_flyout();
    }

    /// The icon: up to four accounts, the most urgent kept when there are more, in their order.
    fn render_icon(&mut self) {
        let (views, _) = self.groups();
        let mut accounts: Vec<(usize, &view::AccountView)> = views.iter().flat_map(|v| &v.accounts).enumerate().collect();
        if accounts.len() > icon::MAX_ACCOUNTS {
            accounts.sort_by_key(|(i, a)| (urgency(a.light), *i));
            accounts.truncate(icon::MAX_ACCOUNTS);
            accounts.sort_by_key(|(i, _)| *i);
        }
        let cells: Vec<Cell> = accounts
            .iter()
            .map(|(_, a)| Cell {
                light: a.light,
                bars: match (&a.limits, self.settings.show_limits) {
                    (Some(l), true) => l.ends().iter().map(|w| w.left).collect(),
                    _ => vec![],
                },
            })
            .collect();
        let waiting = cells.iter().any(|c| c.light == Light::State(State::Waiting));
        let dim = self.pulse_dim && waiting && self.settings.pulse_waiting;
        let tooltip = view::tooltip(&views);
        let Some(tray) = &self.tray else {
            return;
        };
        let drawn = (cells, dim);
        if self.icon_drawn.as_ref() != Some(&drawn) {
            let rgba = icon::render(&drawn.0, dim, self.taskbar);
            if let Ok(icon) = Icon::from_rgba(rgba, icon::SIZE, icon::SIZE) {
                let _ = tray.set_icon(Some(icon));
            }
            self.icon_drawn = Some(drawn);
        }
        if tooltip != self.tooltip {
            let _ = tray.set_tooltip(Some(&tooltip));
            self.tooltip = tooltip;
        }
    }

    fn pulse(&mut self) {
        let waiting = self.icon_drawn.as_ref().is_some_and(|(cells, _)| cells.iter().any(|c| c.light == Light::State(State::Waiting)));
        let dim = waiting && self.settings.pulse_waiting && !self.pulse_dim;
        if dim != self.pulse_dim {
            self.pulse_dim = dim;
            self.render_icon();
        }
    }

    /// The flyout's rows (see `Row` in ui/flyout.slint).
    fn rows(&self) -> Vec<Row> {
        let (views, hidden) = self.groups();
        let time = now();
        let mut rows = Vec::new();
        let note = |text: String| Row { kind: 3, agent: -1, text: text.into(), ..Default::default() };
        if views.is_empty() {
            rows.push(note("No sessions to show".into()));
        }
        if hidden > 0 {
            rows.push(note(format!("{hidden} hidden session{} (see Settings)", if hidden == 1 { "" } else { "s" })));
        }
        for (i, agent) in views.iter().enumerate() {
            if i > 0 {
                rows.push(Row { kind: 5, ..Default::default() });
            }
            let a = agent.agent as i32;
            rows.push(Row { kind: 0, agent: a, title: agent.agent.title().into(), ..Default::default() });
            for account in &agent.accounts {
                let key = (account.agent, account.account.clone());
                rows.push(Row {
                    kind: 1,
                    agent: a,
                    key: key_text(&key).into(),
                    light: account.light.name().into(),
                    title: account.name.clone().into(),
                    busy: self.checking.contains(&key),
                    ..Default::default()
                });
                let out = account.limits.as_ref().is_some_and(AccountLimits::out);
                if let Some(l) = &account.limits {
                    for w in &l.windows {
                        let left = format!("{}% left", (w.left * 100.0).round());
                        let (text, hover) = if w.resets_at == 0 {
                            (left, String::new())
                        } else {
                            let until = format!("{left}, resets in {}", age(w.resets_at.saturating_sub(time)));
                            let at = format!("{left}, resets at {}", clock(w.resets_at, time));
                            if self.settings.reset_clock { (at, until) } else { (until, at) }
                        };
                        rows.push(Row {
                            kind: 2,
                            agent: a,
                            title: window_name(w.minutes).into(),
                            text: text.into(),
                            hover_text: hover.into(),
                            left: w.left as f32,
                            level: match level(w.left) {
                                Level::Ok => 0,
                                Level::Low => 1,
                                Level::Out => 2,
                            },
                            sections: if w.minutes == WEEK { self.settings.weekly_sections as i32 } else { 1 },
                            ..Default::default()
                        });
                    }
                    if time.saturating_sub(l.updated) > limits::STALE {
                        rows.push(Row { kind: 3, agent: a, text: format!("limits as of {} ago", age(time - l.updated)).into(), ..Default::default() });
                    }
                }
                for s in &account.sessions {
                    let plan = self.plans.get(&s.session).filter(|p| p.is_planned());
                    // under it: when it resumes, and what a waiting session asks
                    let mut lines = Vec::new();
                    if let Some(p) = plan {
                        lines.push(if p.at > time { format!("resumes in {}, at {}", age(p.at - time), clock(p.at, time)) } else { "resumes now".into() });
                    }
                    if s.state == State::Waiting && self.settings.show_messages && !s.message.is_empty() {
                        lines.push(s.message.clone());
                    }
                    let detail = lines.join("\n");
                    rows.push(Row {
                        kind: 4,
                        agent: a,
                        key: s.session.clone().into(),
                        light: s.state.name().into(),
                        title: s.project.clone().into(),
                        text: view::session_text(s, time, None).into(),
                        detail: detail.into(),
                        // the alarm for a session stopped by its limit, or one not busy in an account out of it
                        alarm: plan.is_some() || s.state == State::Limited || (out && !s.state.is_busy()),
                        alarm_on: plan.is_some(),
                        busy: self.planning.contains(&s.session),
                        muted: s.muted,
                        ..Default::default()
                    });
                }
            }
        }
        rows
    }

    fn render_flyout(&mut self) {
        if !self.flyout.window().is_visible() {
            return;
        }
        self.flyout.set_rows(ModelRc::new(VecModel::from(self.rows())));
        self.flyout.set_auto_check(self.settings.limits_auto_check);
        self.flyout.set_check_minutes(self.settings.limits_check_minutes as i32);
        // its height follows its rows: keep it by the icon
        Timer::single_shot(Duration::from_millis(30), || act(App::place_flyout));
    }

    // ---- the flyout ----

    fn toggle_flyout(&mut self, anchor: Option<Anchor>) {
        if self.flyout.window().is_visible() {
            self.hide_flyout();
            return;
        }
        // the click that took the focus away has just hidden it: that click closes it
        if self.hidden_at.is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
            return;
        }
        self.show_flyout(anchor);
    }

    fn show_flyout(&mut self, anchor: Option<Anchor>) {
        if anchor.is_some() {
            self.anchor = anchor;
        }
        self.reload_settings_if_changed();
        if let Some(a) = self.anchor.or_else(default_anchor) {
            let scale = self.flyout.window().scale_factor() as f64;
            if let Some((_, top, _, bottom)) = sessions_platform::work_area(a.x as i32, a.y as i32) {
                // half the screen, less the footer
                self.flyout.set_max_list_height(((bottom - top) as f64 / 2.0 / scale - 90.0).max(150.0) as f32);
            }
        }
        self.flyout.set_rows(ModelRc::new(VecModel::from(self.rows())));
        self.flyout.set_auto_check(self.settings.limits_auto_check);
        self.flyout.set_check_minutes(self.settings.limits_check_minutes as i32);
        if self.flyout.show().is_err() {
            return;
        }
        self.shown_at = Some(Instant::now());
        self.place_flyout();
        self.flyout.window().with_winit_window(|w| {
            #[cfg(windows)]
            {
                use winit::platform::windows::WindowExtWindows;
                w.set_skip_taskbar(true);
            }
            w.focus_window();
        });
        if !self.flyout_events {
            self.flyout_events = true;
            self.flyout.window().on_winit_window_event(|_window, event| {
                // the first time, the window is created only after show(), too late for the call above
                #[cfg(windows)]
                if let winit::event::WindowEvent::Focused(true) = event {
                    use winit::platform::windows::WindowExtWindows;
                    _window.with_winit_window(|w| w.set_skip_taskbar(true));
                }
                if let winit::event::WindowEvent::Focused(false) = event {
                    act(|app| {
                        // a window that just showed may lose the focus to the click that opened it
                        if app.shown_at.is_some_and(|t| t.elapsed() > Duration::from_millis(250)) {
                            app.hide_flyout();
                        }
                    });
                }
                EventResult::Propagate
            });
        }
        // what the flyout shows should be current: sweep, and ask for limits still unknown (once a minute at most)
        self.request_sweep();
        if self.polled.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            let unknown = self.unknown_limits();
            self.poll(unknown, vec![]);
        }
    }

    fn hide_flyout(&mut self) {
        if self.flyout.window().is_visible() {
            let _ = self.flyout.hide();
            self.hidden_at = Some(Instant::now());
        }
    }

    /// By the icon: above a taskbar at the bottom, below one at the top, beside one on a side.
    fn place_flyout(&mut self) {
        let window = self.flyout.window();
        if !window.is_visible() {
            return;
        }
        let Some(a) = self.anchor.or_else(default_anchor) else {
            return;
        };
        let size = window.size();
        let (w, h) = (size.width as f64, size.height as f64);
        let (cx, cy) = (a.x + a.width / 2.0, a.y + a.height / 2.0);
        let gap = 8.0 * window.scale_factor() as f64;
        let (x, y) = match sessions_platform::work_area(cx as i32, cy as i32) {
            Some((left, top, right, bottom)) => {
                let (left, top, right, bottom) = (left as f64, top as f64, right as f64, bottom as f64);
                let x = if cx >= right {
                    right - w - gap
                } else if cx <= left {
                    left + gap
                } else {
                    (cx - w / 2.0).clamp(left + gap, (right - w - gap).max(left + gap))
                };
                let y = if cy >= bottom {
                    bottom - h - gap
                } else if cy <= top {
                    top + gap
                } else {
                    (cy - h / 2.0).clamp(top + gap, (bottom - h - gap).max(top + gap))
                };
                (x, y)
            }
            // a menu bar at the top (macOS): under the icon
            None => ((cx - w / 2.0).max(gap), a.y + a.height + gap / 2.0),
        };
        window.set_position(slint::PhysicalPosition::new(x as i32, y as i32));
    }

    fn activate(&mut self, id: &str) {
        let Some(s) = self.sessions.iter().find(|s| s.session == id).cloned() else {
            return;
        };
        self.hide_flyout();
        let config = account_dir(&self.dirs, s.agent, &s.account);
        background(move || {
            if sessions_platform::raise_session(s.pid) {
                return;
            }
            let shown = match s.agent {
                Agent::Claude => attach(&s, &config),
                // Codex has no background sessions to attach to
                Agent::Codex => Err("its terminal window was not found".into()),
            };
            if let Err(why) = shown {
                sessions_platform::notify(TITLE, &format!("Can't show {}: {why}", s.project));
            }
        });
    }

    fn toggle_mute(&mut self, id: &str) {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.session == id) {
            s.muted = !s.muted;
            let _ = set_muted(&self.dir, id, s.muted);
        }
        self.render();
    }

    fn alarm(&mut self, id: &str) {
        if self.plans.get(id).is_some_and(Plan::is_planned) {
            self.cancel(id);
        } else {
            self.plan(id, false);
        }
    }

    fn set_auto_check(&mut self, on: bool) {
        self.settings.limits_auto_check = on;
        self.save_settings();
        if on {
            let open = self.open.iter().cloned().collect();
            self.poll(open, vec![]);
        }
    }

    // ---- settings ----

    fn save_settings(&mut self) {
        self.settings = self.settings.clone().clamped();
        if let Err(e) = self.settings.save() {
            notify(format!("The settings can't be saved: {e}"));
        }
        self.settings_modified = modified(&settings::settings_path());
        self.start_timers();
        self.icon_drawn = None;
        self.render();
        self.fill_settings_window();
    }

    fn start_timers(&mut self) {
        let s = &self.settings;
        self.timers.sweep.start(TimerMode::Repeated, Duration::from_secs(s.refresh_interval as u64), || act(App::request_sweep));
        self.timers.codex.start(TimerMode::Repeated, Duration::from_secs(s.limits_interval as u64), || {
            act(|app| {
                let working = app.working.iter().cloned().collect();
                app.poll(working, vec![]);
            })
        });
        if s.limits_auto_check {
            self.timers.check.start(TimerMode::Repeated, Duration::from_secs(s.limits_check_minutes as u64 * 60), || {
                act(|app| {
                    let open = app.open.iter().cloned().collect();
                    app.poll(open, vec![]);
                })
            });
        } else {
            self.timers.check.stop();
        }
        if !self.timers.pulse.running() {
            self.timers.pulse.start(TimerMode::Repeated, Duration::from_millis(700), || act(App::pulse));
        }
    }

    /// Every account: the config dirs in the home directory, those with sessions, and those the saved order names;
    /// by agent, in their order.
    fn accounts(&self) -> Vec<(Agent, Vec<(String, String)>)> {
        let home = dirs::home_dir().unwrap_or_default();
        let mut found: BTreeMap<Key, String> = BTreeMap::new();
        for dir in config_dirs(&home) {
            let agent = dir_agent(&dir);
            found.insert((agent, sessions_core::account::account_name(&dir, agent)), dir.display().to_string());
        }
        for s in &self.sessions {
            found.entry((s.agent, s.account.clone())).or_insert_with(|| account_dir(&self.dirs, s.agent, &s.account).display().to_string());
        }
        for key in &self.settings.account_order {
            let (agent, account) = match key.strip_prefix("codex:") {
                Some(account) => (Agent::Codex, account),
                None => (Agent::Claude, key.as_str()),
            };
            found.entry((agent, account.to_string())).or_insert_with(|| account_dir(&self.dirs, agent, account).display().to_string());
        }
        Agent::ALL
            .into_iter()
            .map(|agent| {
                let mut accounts: Vec<(String, String)> =
                    found.iter().filter(|((a, _), _)| *a == agent).map(|((_, id), path)| (id.clone(), path.clone())).collect();
                accounts.sort_by(|x, y| self.settings.rank(agent, &x.0).cmp(&self.settings.rank(agent, &y.0)).then(x.0.cmp(&y.0)));
                (agent, accounts)
            })
            .filter(|(_, accounts)| !accounts.is_empty())
            .collect()
    }

    fn open_settings(&mut self, page: i32) {
        self.hide_flyout();
        if self.settings_window.is_none() {
            let Ok(window) = SettingsWindow::new() else {
                return;
            };
            window.set_version(env!("CARGO_PKG_VERSION").into());
            window.on_changed(|| act(App::settings_changed));
            window.on_autostart_toggled(|on| {
                act(move |app| {
                    if let Err(e) = sessions_platform::set_autostart(on) {
                        notify(format!("Starting with the system can't be changed: {e}"));
                    }
                    app.fill_settings_window();
                })
            });
            window.on_rename(|key, name| {
                let (key, name) = (key.to_string(), name.to_string());
                act(move |app| app.rename(&key, &name))
            });
            window.on_move(|key, by| {
                let key = key.to_string();
                act(move |app| app.move_account(&key, by))
            });
            window.on_wire_hooks(|install| act(move |app| app.wire_hooks(install)));
            window.on_open_url(|url| sessions_platform::open_url(&url));
            self.settings_window = Some(window);
        }
        self.fill_settings_window();
        if let Some(window) = &self.settings_window {
            window.set_page(page);
            let _ = window.show();
            window.window().with_winit_window(|w| w.focus_window());
        }
    }

    fn fill_settings_window(&mut self) {
        let Some(w) = &self.settings_window else {
            return;
        };
        let s = &self.settings;
        w.set_show_idle(s.show_idle);
        w.set_show_done(s.show_done);
        w.set_pulse_waiting(s.pulse_waiting);
        w.set_show_limits(s.show_limits);
        w.set_show_messages(s.show_messages);
        w.set_reset_clock(s.reset_clock);
        w.set_weekly_sections(s.weekly_sections as i32);
        w.set_limits_auto_check(s.limits_auto_check);
        w.set_limits_check_minutes(s.limits_check_minutes as i32);
        w.set_auto_resume(s.auto_resume);
        w.set_refresh_interval(s.refresh_interval as i32);
        w.set_limits_interval(s.limits_interval as i32);
        w.set_autostart(sessions_platform::autostart_enabled());
        w.set_hook_status(self.hook_status.clone().into());
        let mut rows = Vec::new();
        self.listed = self.accounts();
        for (agent, accounts) in self.listed.clone() {
            rows.push(AccountRow { heading: true, agent: agent as i32, id: format!("{} accounts", agent.title()).into(), ..Default::default() });
            let last = accounts.len().saturating_sub(1);
            for (i, (id, path)) in accounts.into_iter().enumerate() {
                let key = account_key(agent, &id);
                rows.push(AccountRow {
                    heading: false,
                    agent: agent as i32,
                    name: s.account_names.get(&key).cloned().unwrap_or_default().into(),
                    key: key.into(),
                    id: id.into(),
                    path: path.into(),
                    first: i == 0,
                    last: i == last,
                });
            }
        }
        w.set_accounts(ModelRc::new(VecModel::from(rows)));
    }

    fn settings_changed(&mut self) {
        let Some(w) = &self.settings_window else {
            return;
        };
        let off = |v: i32| v.max(0) as u32;
        let s = &mut self.settings;
        let auto_resume_was = s.auto_resume;
        s.show_idle = w.get_show_idle();
        s.show_done = w.get_show_done();
        s.pulse_waiting = w.get_pulse_waiting();
        s.show_limits = w.get_show_limits();
        s.show_messages = w.get_show_messages();
        s.reset_clock = w.get_reset_clock();
        s.weekly_sections = off(w.get_weekly_sections());
        s.limits_auto_check = w.get_limits_auto_check();
        s.limits_check_minutes = off(w.get_limits_check_minutes());
        s.auto_resume = w.get_auto_resume();
        s.refresh_interval = off(w.get_refresh_interval());
        s.limits_interval = off(w.get_limits_interval());
        let auto_check_on = s.limits_auto_check;
        // turning auto-resume off drops the plans it made
        if auto_resume_was && !s.auto_resume {
            for (id, plan) in resume::read_plans(&self.dir) {
                if plan.auto {
                    resume::remove_plan(&self.dir, &id);
                }
            }
        }
        self.save_settings();
        if auto_check_on {
            let open = self.open.iter().cloned().collect();
            self.poll(open, vec![]);
        }
    }

    fn rename(&mut self, key: &str, name: &str) {
        if name.trim().is_empty() {
            self.settings.account_names.remove(key);
        } else {
            self.settings.account_names.insert(key.to_string(), name.trim().to_string());
        }
        // the edit field keeps its text; the rest follows
        let _ = self.settings.save();
        self.settings_modified = modified(&settings::settings_path());
        self.render();
    }

    fn move_account(&mut self, key: &str, by: i32) {
        let (agent, account) = match key.strip_prefix("codex:") {
            Some(account) => (Agent::Codex, account.to_string()),
            None => (Agent::Claude, key.to_string()),
        };
        let shown: Vec<String> = self
            .accounts()
            .into_iter()
            .find(|(a, _)| *a == agent)
            .map(|(_, accounts)| accounts.into_iter().map(|(id, _)| id).collect())
            .unwrap_or_default();
        self.settings.move_account(agent, &shown, &account, by);
        self.save_settings();
    }

    /// Runs the hook's install or uninstall, the one next to this program, and says what it did.
    fn wire_hooks(&mut self, install: bool) {
        let hook = std::env::current_exe().ok().and_then(|exe| Some(exe.parent()?.join(format!("{HOOK}{}", std::env::consts::EXE_SUFFIX))));
        let Some(hook) = hook.filter(|h| h.is_file()) else {
            self.hook_status = format!("{HOOK} was not found next to this program");
            self.fill_settings_window();
            return;
        };
        self.hook_status = if install { "Wiring…".into() } else { "Unwiring…".into() };
        self.fill_settings_window();
        background(move || {
            let out = sessions_platform::command(&hook).arg(if install { "install" } else { "uninstall" }).output();
            let status = match out {
                Ok(out) => {
                    let changed = String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.starts_with("wired") || l.starts_with("unwired")).count();
                    let errors = String::from_utf8_lossy(&out.stderr).lines().count();
                    let what = if install { "Wired into" } else { "Unwired from" };
                    let mut status = format!("{what} {changed} file{}", if changed == 1 { "" } else { "s" });
                    if errors > 0 {
                        status += &format!("; {errors} left as they were (not valid JSON?)");
                    }
                    if install {
                        status += ". Restart running sessions to pick it up";
                    }
                    status
                }
                Err(e) => format!("{HOOK} can't be run: {e}"),
            };
            act(move |app| {
                app.hook_status = status;
                app.fill_settings_window();
            });
        });
    }

    // ---- the tray icon ----

    fn tray_event(&mut self, event: TrayIconEvent) {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, rect, .. } = event {
            let anchor = Anchor {
                x: rect.position.x,
                y: rect.position.y,
                width: rect.size.width as f64,
                height: rect.size.height as f64,
            };
            self.toggle_flyout(Some(anchor));
        }
    }

    fn menu(&mut self, id: &str) {
        match id {
            "settings" => self.open_settings(0),
            "accounts" => self.open_settings(1),
            "colours" => self.open_settings(2),
            "about" => self.open_settings(3),
            "quit" => {
                let _ = slint::quit_event_loop();
            }
            _ => {}
        }
    }
}

/// Lower is more urgent; muted last.
fn urgency(light: Light) -> usize {
    match light {
        Light::State(s) => s as usize,
        Light::Muted => State::ALL.len(),
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The bottom-right corner of the primary work area, for a flyout opened without a click (`--open`).
fn default_anchor() -> Option<Anchor> {
    let (_, _, right, bottom) = sessions_platform::work_area(0, 0)?;
    Some(Anchor { x: right as f64 - 48.0, y: bottom as f64, width: 32.0, height: 32.0 })
}

/// Shows a background Claude session (`claude --bg`, run by Claude's daemon), which has no terminal of its own: a
/// terminal already attached to it, else a new one running `claude attach <job>`. Its job id comes from
/// `claude agents --json` of its account.
fn attach(s: &Session, config: &Path) -> Result<(), String> {
    let claude = fetch::find_program("claude").ok_or("its terminal window was not found")?;
    let out = sessions_platform::command(&claude)
        .args(["agents", "--json"])
        .env("CLAUDE_CONFIG_DIR", config)
        .output()
        .map_err(|e| format!("claude agents --json failed ({e})"))?;
    let jobs: Value = serde_json::from_slice(&out.stdout).map_err(|_| "its terminal window was not found".to_string())?;
    let job = jobs.as_array().and_then(|jobs| jobs.iter().find(|j| j["sessionId"] == s.session.as_str())).ok_or("its terminal window was not found")?;
    let id = job["id"].as_str().ok_or("its terminal window was not found")?;
    let name = job["name"].as_str().unwrap_or("");
    if let Some(mut table) = Table::new() {
        for pid in table.find(|n| Agent::Claude.is_process(n, &[]) || n.to_ascii_lowercase().starts_with("node")) {
            let cmd = table.cmd(pid);
            let Some(at) = cmd.iter().position(|a| a == "attach") else {
                continue;
            };
            let Some(arg) = cmd.get(at + 1) else {
                continue;
            };
            if (arg == id || name.contains(arg.as_str())) && sessions_platform::raise_session(pid) {
                return Ok(());
            }
        }
    }
    let cwd = Path::new(&s.cwd);
    let cwd = if cwd.is_dir() { cwd.to_path_buf() } else { dirs::home_dir().unwrap_or_default() };
    sessions_platform::open_terminal(&cwd, &claude.to_string_lossy(), &["attach", id], &[("CLAUDE_CONFIG_DIR", config)])
        .map_err(|e| format!("a terminal can't be opened ({e})"))
}

/// Watches the state dir (sessions, limits, plans) and the settings: one sweep for each burst of changes.
fn watch(dir: &Path) -> Option<notify::RecommendedWatcher> {
    let (tx, rx) = std::sync::mpsc::channel();
    let mut watcher = notify::recommended_watcher(tx).ok()?;
    for d in [dir.to_path_buf(), limits::limits_dir(dir), resume::resume_dir(dir), settings::config_dir()] {
        let _ = std::fs::create_dir_all(&d);
        let _ = watcher.watch(&d, RecursiveMode::NonRecursive);
    }
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            // a hook writes a file and renames it: one sweep for the burst
            std::thread::sleep(Duration::from_millis(100));
            while rx.try_recv().is_ok() {}
            act(App::request_sweep);
        }
    });
    Some(watcher)
}

fn menu() -> Menu {
    let menu = Menu::new();
    let items = [("settings", "Settings…"), ("accounts", "Accounts…"), ("colours", "Colours…"), ("about", "About…")];
    for (id, text) in items {
        let _ = menu.append(&MenuItem::with_id(id, text, true, None));
    }
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("quit", "Quit", true, None));
    menu
}

/// `--open`: show the flyout at start; `--settings [page]`: open the settings window (0 Settings, 1 Accounts,
/// 2 Colours, 3 About). For trying the app where the icon can't be clicked, such as under Wine.
pub fn run() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !sessions_platform::single_instance() {
        sessions_platform::notify(TITLE, "It is already running: its icon is in the notification area.");
        return;
    }
    let open_flyout = args.iter().any(|a| a == "--open");
    let open_page = args.iter().position(|a| a == "--settings").map(|i| args.get(i + 1).and_then(|p| p.parse().ok()).unwrap_or(0));

    if let Err(e) = slint::BackendSelector::new().backend_name("winit".into()).select() {
        eprintln!("the window system can't be used: {e}");
        return;
    }
    let Ok(flyout) = Flyout::new() else {
        eprintln!("the flyout can't be made");
        return;
    };
    flyout.on_activate(|id| {
        let id = id.to_string();
        act(move |app| app.activate(&id))
    });
    flyout.on_mute(|id| {
        let id = id.to_string();
        act(move |app| app.toggle_mute(&id))
    });
    flyout.on_alarm(|id| {
        let id = id.to_string();
        act(move |app| app.alarm(&id))
    });
    flyout.on_refresh(|key| {
        if let Some(key) = key_from(&key) {
            act(move |app| app.poll(vec![], vec![key]))
        }
    });
    flyout.on_auto_check_toggled(|on| act(move |app| app.set_auto_check(on)));
    flyout.on_open_settings(|| act(|app| app.open_settings(0)));
    flyout.on_dismiss(|| act(App::hide_flyout));

    let app = App::new(flyout);
    let watcher = watch(&app.dir);
    APP.with(|cell| *cell.borrow_mut() = Some(app));

    TrayIconEvent::set_event_handler(Some(|event| {
        let _ = slint::invoke_from_event_loop(move || act(move |app| app.tray_event(event)));
    }));
    MenuEvent::set_event_handler(Some(|event: MenuEvent| {
        let id = event.id.0.clone();
        let _ = slint::invoke_from_event_loop(move || act(move |app| app.menu(&id)));
    }));

    // macOS wants the icon made once the event loop runs
    let started = Rc::new(Timer::default());
    started.start(TimerMode::SingleShot, Duration::ZERO, move || {
        act(move |app| {
            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu()))
                .with_menu_on_left_click(false)
                .with_icon(Icon::from_rgba(icon::render(&[], false, app.taskbar), icon::SIZE, icon::SIZE).expect("a square RGBA icon"))
                .with_tooltip("Claude and Codex: no sessions")
                .build();
            match tray {
                Ok(tray) => app.tray = Some(tray),
                Err(e) => eprintln!("the tray icon can't be made: {e}"),
            }
            app.start_timers();
            app.request_sweep();
            if open_flyout {
                app.show_flyout(None);
            }
            if let Some(page) = open_page {
                app.open_settings(page);
            }
        })
    });

    let _ = slint::run_event_loop_until_quit();
    drop(watcher);
    APP.with(|cell| {
        if let Ok(mut app) = cell.try_borrow_mut() {
            if let Some(app) = app.as_mut() {
                app.tray = None;
            }
        }
    });
}
