//! Fallback taskbar icons for apps with no matching .desktop icon. White
//! 24x24 glyphs tinted by Slint's `colorize`, like the tray icons in wifi.rs.
//! `taskbar_fallback_icon` in settings.conf picks one: 0 window, 1 terminal,
//! 2 globe, 3 document, 4 gear.

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::wifi::icon;

/// The fallback glyph for `pref` (clamped by the caller to 0-4).
pub fn fallback_icon(pref: i32) -> SharedPixelBuffer<Rgba8Pixel> {
    match pref {
        1 => terminal_icon(),
        2 => globe_icon(),
        3 => document_icon(),
        4 => crate::wifi::gear_icon(),
        _ => window_icon(),
    }
}

/// Window: rounded-corner frame with a filled title bar.
fn window_icon() -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    icon(S, |x, y| {
        let in_box = (3.5..=20.5).contains(&x) && (4.0..=20.0).contains(&y);
        let client = (5.5..=18.5).contains(&x) && (9.0..=18.0).contains(&y);
        in_box && !client
    })
}

/// Terminal: frame with a `>` prompt and a `_` cursor.
fn terminal_icon() -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    icon(S, |x, y| {
        let frame = (3.0..=21.0).contains(&x)
            && (4.0..=20.0).contains(&y)
            && !((5.0..=19.0).contains(&x) && (6.0..=18.0).contains(&y));
        let chevron = (6.0..=10.0).contains(&x)
            && (8.0..=15.0).contains(&y)
            && ((x - 6.5) + (y - 11.5).abs() - 3.2).abs() < 1.0;
        let cursor = (11.5..=15.5).contains(&x) && (14.0..=15.5).contains(&y);
        frame || chevron || cursor
    })
}

/// Globe: ring with a meridian ellipse and an equator line.
fn globe_icon() -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    icon(S, |x, y| {
        let (dx, dy) = (x - 12.0, y - 12.0);
        let r = (dx * dx + dy * dy).sqrt();
        let ring = (7.4..=9.2).contains(&r);
        let meridian = (((dx / 4.0).powi(2) + (dy / 8.3).powi(2)) - 1.0).abs() < 0.28;
        let equator = dy.abs() < 0.9 && r <= 8.3;
        ring || meridian || equator
    })
}

/// Document: page outline with two text lines.
fn document_icon() -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    icon(S, |x, y| {
        let frame = (6.5..=17.5).contains(&x)
            && (3.5..=20.5).contains(&y)
            && !((8.5..=15.5).contains(&x) && (5.5..=18.5).contains(&y));
        let line1 = (9.5..=14.5).contains(&x) && (9.0..=10.5).contains(&y);
        let line2 = (9.5..=14.5).contains(&x) && (12.5..=14.0).contains(&y);
        frame || line1 || line2
    })
}
