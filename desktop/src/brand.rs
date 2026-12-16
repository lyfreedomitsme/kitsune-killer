use std::{f32::consts::PI, time::Duration};

use cpui::{App, Bitmap, Color, Context, FillRule, Offscreen, Painter, Path, Rect, Theme, Ui};

const LILAC: Color = Color::hex(0xc5acff);
const TILE: Color = Color::hex(0x302248);

fn polygon(path: &mut Path, points: impl IntoIterator<Item = (f32, f32)>) {
    let mut points = points.into_iter();
    if let Some((x, y)) = points.next() {
        path.move_to(x, y);
        for (x, y) in points {
            path.line_to(x, y);
        }
        path.close();
    }
}

fn fox(p: &mut Painter<'_>, center: (f32, f32), size: f32, ink: Color) {
    // All coordinates are relative to the center line. The right side mirrors the left.
    let half = [
        (-12.0, -19.0),
        (-34.0, -37.0),
        (-31.0, 3.0),
        (-22.0, 18.0),
        (-10.0, 30.0),
    ];
    let eye = [(-26.0, -6.0), (-8.0, 2.0), (-7.0, 9.0), (-19.0, 7.0)];
    let place = |(x, y): (f32, f32)| (center.0 + x * size / 80.0, center.1 + y * size / 80.0);
    let reflect = |(x, y): (f32, f32)| (-x, y);
    let mut path = Path::new();
    polygon(
        &mut path,
        [(0.0, -19.0)]
            .into_iter()
            .chain(half)
            .chain([(0.0, 39.0)])
            .chain(half.into_iter().rev().map(reflect))
            .map(place),
    );
    polygon(&mut path, eye.into_iter().map(place));
    polygon(&mut path, eye.into_iter().map(reflect).map(place));
    polygon(
        &mut path,
        [(-6.0, 20.0), (0.0, 18.0), (6.0, 20.0), (0.0, 27.0)]
            .into_iter()
            .map(place),
    );
    p.fill_path(&path, FillRule::EvenOdd, ink);
}

pub fn badge(p: &mut Painter<'_>, size: f32) {
    p.rounded(Rect::new(0.0, 0.0, size, size), size * 0.24, TILE);
    fox(p, (size / 2.0, size / 2.0), size * 0.64, LILAC);
}

pub fn tray_badge(p: &mut Painter<'_>, size: f32, connected: bool) {
    let (background, ink) = if connected {
        (TILE, LILAC)
    } else {
        (Color::hex(0x303036), Color::hex(0xb9b9c3))
    };
    p.rounded(Rect::new(0.0, 0.0, size, size), size * 0.24, background);
    fox(p, (size / 2.0, size / 2.0), size * 0.76, ink);
}

pub fn vpn_emblem(ui: &mut Ui<'_>, active: bool) {
    let phase = active.then(|| {
        const PERIOD: f64 = 3.8;
        ui.request_repaint_after(Duration::from_millis(32));
        (ui.elapsed().as_secs_f64().rem_euclid(PERIOD) / PERIOD) as f32
    });
    ui.canvas(164, 164).paint(|p| emblem(p, active, phase));
}

fn emblem(p: &mut Painter<'_>, active: bool, phase: Option<f32>) {
    let color = if active { Color::hex(0x8be4b7) } else { LILAC };
    let center = (82.0, 82.0);
    p.rounded(Rect::new(30.0, 30.0, 104.0, 104.0), 52.0, color.alpha(0.07));
    if let Some(phase) = phase {
        p.circle(center, 52.0, 1.0, color.alpha(0.25));
        p.circle(center, 78.0, 1.0, color.alpha(0.10));
        for offset in [0.0, 0.5] {
            let progress = (phase + offset).fract();
            let radius = 52.0 + 29.0 * progress;
            // Fade at both ends so the wave disappears before beginning again.
            let intensity = (progress * PI).sin().powi(2) * (1.0 - 0.55 * progress);
            p.circle(center, radius, 4.0, color.alpha(0.14 * intensity));
            p.circle(center, radius, 1.1, color.alpha(0.60 * intensity));
        }
    } else {
        for (radius, opacity) in [(78.0, 0.12), (65.0, 0.18), (52.0, 0.28)] {
            p.circle(center, radius, 1.0, color.alpha(opacity));
        }
    }
    fox(p, center, 75.0, color);
}

pub fn window_icon() -> Result<Bitmap, cpui::Error> {
    bitmap(None)
}

pub fn tray_icon(connected: bool) -> Result<Bitmap, cpui::Error> {
    bitmap(Some(connected))
}

fn bitmap(tray: Option<bool>) -> Result<Bitmap, cpui::Error> {
    struct Tile(Option<bool>);
    impl App for Tile {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.canvas(64, 64).paint(|p| match self.0 {
                Some(connected) => tray_badge(p, 64.0, connected),
                None => badge(p, 64.0),
            });
        }
    }

    let mut target = Offscreen::new_transparent(64.0, 64.0, 1.0)?;
    Context::new(Theme::dark()).frame(&mut target, &mut Tile(tray));
    let frame = target.snapshot();
    let rgba: Vec<u8> = frame
        .pixels
        .iter()
        .flat_map(|&pixel| {
            let [a, r, g, b] = pixel.to_be_bytes();
            let unpremultiply =
                |component: u8| (u32::from(component) * 255 / u32::from(a.max(1))).min(255) as u8;
            [unpremultiply(r), unpremultiply(g), unpremultiply(b), a]
        })
        .collect();
    Ok(
        Bitmap::from_rgba(frame.width as u32, frame.height as u32, rgba)
            .expect("the frame dimensions match its pixel count"),
    )
}
