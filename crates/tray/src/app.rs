use std::sync::mpsc::channel;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};
use sessions_core::session::{load_sessions, state_dir, worst_state};
use sessions_core::State;
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, TrayIconBuilder};

enum UserEvent {
    Refresh,
    Menu(MenuEvent),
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

/// No `&` in it (the Windows notification area reads one as a mnemonic prefix and underlines the next letter), and
/// under 64 characters (older shells, and Wine, cut it there).
fn tooltip(state: Option<State>, count: usize) -> String {
    match state {
        None => "Claude and Codex: no sessions".into(),
        Some(s) => {
            let plural = if count == 1 { "" } else { "s" };
            format!("Claude and Codex: {count} session{plural}, most urgent {}", s.text())
        }
    }
}

pub fn run() {
    #[allow(unused_mut)] // set on macOS only
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    // a menu-bar app: no Dock icon, no app menu
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
    }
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
    // through the event loop, which waits for its events: a channel polled from it would wait for some other event
    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = proxy.send_event(UserEvent::Menu(e));
    }));

    // macOS wants the icon made once the event loop runs, not before; StartCause::Init is the earliest
    let mut tray = None;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                let sessions = load_sessions(&dir);
                let state = worst_state(&sessions);
                tray = Some(
                    TrayIconBuilder::new()
                        .with_menu(Box::new(menu.clone()))
                        .with_icon(icon(state))
                        .with_tooltip(tooltip(state, sessions.len()))
                        .build()
                        .expect("a tray icon"),
                );
            }
            Event::UserEvent(UserEvent::Refresh) => {
                if let Some(tray) = &tray {
                    let sessions = load_sessions(&dir);
                    let state = worst_state(&sessions);
                    let _ = tray.set_icon(Some(icon(state)));
                    let _ = tray.set_tooltip(Some(tooltip(state, sessions.len())));
                }
            }
            Event::UserEvent(UserEvent::Menu(e)) if e.id == quit.id() => *flow = ControlFlow::Exit,
            _ => {}
        }
        let _ = &watcher; // keeps the watcher alive as long as the loop runs
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tooltip_fits_and_has_no_mnemonic() {
        let states = [State::Limited, State::Waiting, State::Working, State::Monitor, State::Shell, State::Done, State::Idle];
        for tip in states.map(|s| tooltip(Some(s), 99)).into_iter().chain([tooltip(None, 0)]) {
            assert!(tip.chars().count() < 64, "{tip}");
            assert!(!tip.contains('&'), "{tip}");
        }
        assert_eq!(tooltip(Some(State::Done), 1), "Claude and Codex: 1 session, most urgent done");
    }
}
