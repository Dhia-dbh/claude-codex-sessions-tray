use std::sync::mpsc::channel;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use sessions_core::session::{load_sessions, state_dir, worst_state};
use sessions_core::State;
use tao::event::Event;
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIconBuilder};

enum UserEvent {
    Refresh,
}

/// the colours of the GNOME extension's lights
fn colour(state: Option<State>) -> [u8; 3] {
    match state {
        Some(State::Limited | State::Waiting) => [0xe0, 0x3c, 0x3c],
        Some(State::Working) => [0xf5, 0xa6, 0x23],
        Some(State::Monitor) => [0x9b, 0x59, 0xd0],
        Some(State::Shell) => [0x3b, 0x82, 0xd6],
        Some(State::Done) => [0x2e, 0xc2, 0x7e],
        Some(State::Idle) | None => [0x8a, 0x8a, 0x8a],
    }
}

/// a filled disc on a transparent square
fn icon(state: Option<State>) -> Icon {
    const SIZE: u32 = 32;
    let [r, g, b] = colour(state);
    let mut rgba = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    let centre = (SIZE as f32 - 1.0) / 2.0;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - centre).powi(2) + (y as f32 - centre).powi(2)).sqrt();
            let alpha = (centre + 1.0 - d).clamp(0.0, 1.0); // one pixel of anti-aliasing
            rgba.extend_from_slice(&[r, g, b, (alpha * 255.0) as u8]);
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).expect("a square RGBA buffer")
}

fn tooltip(state: Option<State>, count: usize) -> String {
    match state {
        None => "Claude & Codex Sessions: no open sessions".into(),
        Some(s) => format!("Claude & Codex Sessions: {count} open, most urgent {}", s.text()),
    }
}

pub fn run() {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // the hook writes a file per session: refresh whenever the directory changes
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let (tx, rx) = channel();
    let mut watcher = notify::recommended_watcher(tx).expect("a file watcher");
    watcher.watch(&dir, RecursiveMode::NonRecursive).expect("the state directory to be watchable");
    std::thread::spawn(move || {
        while rx.recv().is_ok() {
            // a hook's write and rename arrive together: one refresh will do
            std::thread::sleep(Duration::from_millis(50));
            while rx.try_recv().is_ok() {}
            if proxy.send_event(UserEvent::Refresh).is_err() {
                break;
            }
        }
    });

    let quit = MenuItem::new("Quit", true, None);
    let menu = Menu::new();
    menu.append(&quit).expect("a menu item");

    let sessions = load_sessions(&dir);
    let state = worst_state(&sessions);
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_icon(icon(state))
        .with_tooltip(tooltip(state, sessions.len()))
        .build()
        .expect("a tray icon");

    let menu_events = MenuEvent::receiver();
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        if let Event::UserEvent(UserEvent::Refresh) = event {
            let sessions = load_sessions(&dir);
            let state = worst_state(&sessions);
            let _ = tray.set_icon(Some(icon(state)));
            let _ = tray.set_tooltip(Some(tooltip(state, sessions.len())));
        }
        if let Ok(e) = menu_events.try_recv() {
            if e.id == quit.id() {
                *flow = ControlFlow::Exit;
            }
        }
        let _ = &watcher; // keeps the watcher alive as long as the loop runs
    });
}
