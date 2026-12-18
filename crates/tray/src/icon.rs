//! The tray icon, drawn: one light per account (up to four), coloured by its most urgent unmuted session, and under
//! each, when the setting is on, the account's limits are known and there are at most two accounts, its 5h and weekly
//! bars. A grey ring when there are
//! no sessions. Plain RGBA, so it is tested on any OS.

use sessions_core::limits::{level, Level};
use sessions_core::view::Light;
use sessions_core::State;

pub const SIZE: u32 = 32;
/// Accounts the icon has room for; the tooltip and the flyout list them all.
pub const MAX_ACCOUNTS: usize = 4;

type Rgb = [u8; 3];

/// The colours of the GNOME extension's lights.
pub fn colour(state: State) -> Rgb {
    match state {
        State::Limited => [0xc0, 0x1c, 0x28],
        State::Waiting => [0xe0, 0x1b, 0x24],
        State::Working => [0xe5, 0xa5, 0x0a],
        State::Monitor => [0x91, 0x41, 0xac],
        State::Shell => [0x35, 0x84, 0xe4],
        State::Done => [0x2e, 0xc2, 0x7e],
        State::Idle => [0x9a, 0x99, 0x96],
    }
}

const GREY: Rgb = [0x9a, 0x99, 0x96];
/// the ring round a limited light, so it differs from a waiting one without colour
const LIMITED_RING: Rgb = [0xff, 0x7b, 0x63];
const AMBER: Rgb = [0xe5, 0xa5, 0x0a];
const RED: Rgb = [0xe0, 0x1b, 0x24];

/// One account in the icon.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub light: Light,
    /// share left of its shortest and longest windows; empty when not shown
    pub bars: Vec<f64>,
}

/// What the icon is drawn on: bars that empty as they are used need a fill that shows on the taskbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Taskbar {
    Dark,
    Light,
}

struct Canvas {
    rgba: Vec<f32>,
}

/// 4×4 samples a pixel: shapes get smooth edges.
const SAMPLES: u32 = 4;

impl Canvas {
    fn new() -> Canvas {
        Canvas { rgba: vec![0.0; (SIZE * SIZE * 4) as usize] }
    }

    /// Paints `inside(x, y)` (in pixels, as floats) with a colour and an opacity, by coverage.
    /// `bounds`: x0, y0, x1, y1.
    fn fill(&mut self, colour: Rgb, alpha: f32, bounds: (f32, f32, f32, f32), inside: impl Fn(f32, f32) -> bool) {
        let (x0, y0, x1, y1) = bounds;
        let (px0, py0) = (x0.floor().max(0.0) as u32, y0.floor().max(0.0) as u32);
        let (px1, py1) = ((x1.ceil() as u32).min(SIZE), (y1.ceil() as u32).min(SIZE));
        for py in py0..py1 {
            for px in px0..px1 {
                let mut hits = 0;
                for sy in 0..SAMPLES {
                    for sx in 0..SAMPLES {
                        let x = px as f32 + (sx as f32 + 0.5) / SAMPLES as f32;
                        let y = py as f32 + (sy as f32 + 0.5) / SAMPLES as f32;
                        hits += u32::from(inside(x, y));
                    }
                }
                let a = alpha * hits as f32 / (SAMPLES * SAMPLES) as f32;
                if a <= 0.0 {
                    continue;
                }
                let i = ((py * SIZE + px) * 4) as usize;
                let under = self.rgba[i + 3];
                let out = a + under * (1.0 - a);
                for c in 0..3 {
                    let src = colour[c] as f32 / 255.0;
                    self.rgba[i + c] = (src * a + self.rgba[i + c] * under * (1.0 - a)) / out.max(f32::EPSILON);
                }
                self.rgba[i + 3] = out;
            }
        }
    }

    fn disc(&mut self, colour: Rgb, alpha: f32, cx: f32, cy: f32, r: f32) {
        self.fill(colour, alpha, (cx - r, cy - r, cx + r, cy + r), |x, y| (x - cx).powi(2) + (y - cy).powi(2) <= r * r);
    }

    fn ring(&mut self, colour: Rgb, alpha: f32, cx: f32, cy: f32, r: f32, width: f32) {
        let inner = (r - width).max(0.0);
        self.fill(colour, alpha, (cx - r, cy - r, cx + r, cy + r), |x, y| {
            let d = (x - cx).powi(2) + (y - cy).powi(2);
            d <= r * r && d >= inner * inner
        });
    }

    fn rounded(&mut self, colour: Rgb, alpha: f32, x0: f32, y0: f32, x1: f32, y1: f32) {
        if x1 <= x0 {
            return;
        }
        let r = ((y1 - y0) / 2.0).min((x1 - x0) / 2.0);
        self.fill(colour, alpha, (x0, y0, x1, y1), |x, y| {
            let cx = x.clamp(x0 + r, x1 - r);
            let cy = y.clamp(y0 + r, y1 - r);
            (x - cx).powi(2) + (y - cy).powi(2) <= r * r
        });
    }

    fn rgba(self) -> Vec<u8> {
        self.rgba.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect()
    }
}

/// The light: a disc, ringed when limited; a hollow ring when muted. `dim`: the off beat of a waiting light's pulse.
fn light(canvas: &mut Canvas, light: Light, cx: f32, cy: f32, r: f32, dim: bool) {
    match light {
        Light::Muted => canvas.ring(GREY, 1.0, cx, cy, r * 0.8, (r * 0.3).max(1.5)),
        Light::State(state) => {
            let alpha = if dim && state == State::Waiting { 0.4 } else { 1.0 };
            canvas.disc(colour(state), alpha, cx, cy, r);
            if state == State::Limited {
                canvas.ring(LIMITED_RING, 1.0, cx, cy, r, (r * 0.22).max(1.2));
            }
        }
    }
}

fn bar(canvas: &mut Canvas, left: f64, x0: f32, x1: f32, y0: f32, y1: f32, taskbar: Taskbar) {
    let (track, ok): (Rgb, Rgb) = match taskbar {
        Taskbar::Dark => ([0xff, 0xff, 0xff], [0xf6, 0xf5, 0xf4]),
        Taskbar::Light => ([0x00, 0x00, 0x00], [0x3d, 0x3d, 0x3d]),
    };
    canvas.rounded(track, 0.25, x0, y0, x1, y1);
    let fill = match level(left) {
        Level::Ok => ok,
        Level::Low => AMBER,
        Level::Out => RED,
    };
    let end = x0 + (x1 - x0) * left.clamp(0.0, 1.0) as f32;
    if level(left) == Level::Out {
        // nothing left: a red track says so
        canvas.rounded(fill, 0.9, x0, y0, x1, y1);
    } else {
        canvas.rounded(fill, 1.0, x0, y0, end.max(x0 + (y1 - y0)), y1);
    }
}

/// Draws the icon: `SIZE`×`SIZE` RGBA.
pub fn render(cells: &[Cell], dim: bool, taskbar: Taskbar) -> Vec<u8> {
    let mut canvas = Canvas::new();
    let s = SIZE as f32;
    if cells.is_empty() {
        canvas.ring(GREY, 0.9, s / 2.0, s / 2.0, s * 0.34, 3.0);
        return canvas.rgba();
    }
    let cells = &cells[..cells.len().min(MAX_ACCOUNTS)];
    // one: the whole square; two: side by side; three or four: two by two
    let (columns, rows) = match cells.len() {
        1 => (1, 1),
        2 => (2, 1),
        _ => (2, 2),
    };
    let (w, h) = (s / columns as f32, s / rows as f32);
    for (i, cell) in cells.iter().enumerate() {
        let (x0, y0) = ((i % columns) as f32 * w, (i / columns) as f32 * h);
        // bars only where they can be read: with three or four accounts, a cell is 8 pixels at 100 % scale
        let bars = if cells.len() <= 2 { &cell.bars[..cell.bars.len().min(2)] } else { &[][..] };
        if bars.is_empty() {
            let r = w.min(h) / 2.0 - if cells.len() == 1 { 2.0 } else { 1.0 };
            light(&mut canvas, cell.light, x0 + w / 2.0, y0 + h / 2.0, r, dim);
            continue;
        }
        // the light above, its bars under it
        let bar_h = (h / 9.0).max(2.0);
        let gap = (bar_h / 2.0).max(1.0);
        let bars_h = bars.len() as f32 * bar_h + (bars.len() as f32 - 1.0) * gap;
        let room = h - bars_h - gap;
        let r = (room.min(w) / 2.0 - 0.5).max(2.0);
        light(&mut canvas, cell.light, x0 + w / 2.0, y0 + room / 2.0, r, dim);
        let pad = (w / 16.0).max(1.0);
        for (k, left) in bars.iter().enumerate() {
            let top = y0 + room + gap + k as f32 * (bar_h + gap);
            bar(&mut canvas, *left, x0 + pad, x0 + w - pad, top.min(y0 + h - bar_h), (top + bar_h).min(y0 + h), taskbar);
        }
    }
    canvas.rgba()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pixel(rgba: &[u8], x: u32, y: u32) -> [u8; 4] {
        let i = ((y * SIZE + x) * 4) as usize;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    #[test]
    fn one_account_fills_the_icon() {
        let icon = render(&[Cell { light: Light::State(State::Waiting), bars: vec![] }], false, Taskbar::Dark);
        assert_eq!(icon.len(), (SIZE * SIZE * 4) as usize);
        assert_eq!(pixel(&icon, 16, 16), [0xe0, 0x1b, 0x24, 255]);
        assert_eq!(pixel(&icon, 0, 0)[3], 0, "transparent corners");
        // the off beat of the pulse
        let dim = render(&[Cell { light: Light::State(State::Waiting), bars: vec![] }], true, Taskbar::Dark);
        assert!(pixel(&dim, 16, 16)[3] < 128);
    }

    #[test]
    fn several_accounts_share_it() {
        let cells: Vec<Cell> = [State::Working, State::Done, State::Shell]
            .into_iter()
            .map(|s| Cell { light: Light::State(s), bars: vec![] })
            .collect();
        let icon = render(&cells, false, Taskbar::Dark);
        assert_eq!(&pixel(&icon, 8, 8)[..3], &colour(State::Working));
        assert_eq!(&pixel(&icon, 24, 8)[..3], &colour(State::Done));
        assert_eq!(&pixel(&icon, 8, 24)[..3], &colour(State::Shell));
        assert_eq!(pixel(&icon, 24, 24)[3], 0, "no fourth account");
    }

    #[test]
    fn draws_bars_under_the_light() {
        let cell = Cell { light: Light::State(State::Done), bars: vec![1.0, 0.1] };
        let icon = render(&[cell], false, Taskbar::Dark);
        let bottom = (SIZE - 2) as f32;
        // the weekly bar, low: amber at its start, only the track at its end
        assert_eq!(&pixel(&icon, 3, bottom as u32)[..3], &AMBER);
        assert!(pixel(&icon, 28, bottom as u32)[3] < 128);
        let light = render(&[Cell { light: Light::State(State::Done), bars: vec![1.0] }], false, Taskbar::Light);
        assert!(light.contains(&0x3d), "a dark fill on a light taskbar");
    }

    #[test]
    fn no_sessions_is_a_ring_and_muted_is_hollow() {
        let empty = render(&[], false, Taskbar::Dark);
        assert_eq!(pixel(&empty, 16, 16)[3], 0);
        assert!(pixel(&empty, 16, 6)[3] > 0);
        let muted = render(&[Cell { light: Light::Muted, bars: vec![] }], false, Taskbar::Dark);
        assert_eq!(pixel(&muted, 16, 16)[3], 0);
    }
}
