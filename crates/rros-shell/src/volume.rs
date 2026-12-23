//! Volume status for the panel tray + popup: polls PulseAudio via pactl and
//! generates the speaker icon procedurally (white pixels, Slint-tinted).

use std::{process::Command, thread, time::Duration};

use slint::{ComponentHandle, Image, SharedString};

use crate::{Panel, Popup, wifi};

#[derive(Default)]
pub struct VolumeStatus {
    pub available: bool,
    pub volume: u32,
    pub muted: bool,
    pub sinks: Vec<String>,
    pub default_sink: String,
}

/// Speaker glyph: body + cone on the left, sound arcs on the right whose count
/// follows the volume level; a slash replaces the arcs when muted.
pub fn speaker_icon(level: u8, muted: bool) -> slint::SharedPixelBuffer<slint::Rgba8Pixel> {
    const S: u32 = 24;
    wifi::icon(S, move |x, y| {
        // Speaker body: small rect + flared cone.
        let body = (x >= 3.5 && x <= 8.0 && y >= 9.0 && y <= 15.0)
            || triangle(x, y, 8.0, 12.0, 13.5, 6.5, 13.5, 17.5);
        if body {
            return true;
        }
        if muted {
            // Diagonal slash.
            let t = (y - 4.0) / 16.0; // 0..1 along the slash
            return (x - (4.0 + 16.0 * t)).abs() <= 1.1 && y >= 4.0 && y <= 20.0;
        }
        // Sound arcs: annulus sectors centered on the cone mouth (14, 12),
        // opening to the right. `level` 0-100 → 0-2 arcs.
        let dx = x - 14.0;
        let dy = y - 12.0;
        if dx <= 0.0 {
            return false;
        }
        let dist = (dx * dx + dy * dy).sqrt();
        let angle = dy.atan2(dx).abs(); // 0 = straight right
        if angle > 0.9 {
            return false;
        }
        let arc = if level >= 70 {
            2
        } else if level >= 30 {
            1
        } else {
            0
        };
        match arc {
            2 => (3.5..=5.0).contains(&dist) || (6.0..=7.5).contains(&dist),
            1 => (3.5..=5.0).contains(&dist),
            _ => false,
        }
    })
}

fn triangle(x: f64, y: f64, x0: f64, y0: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> bool {
    // Half-plane test for a filled triangle.
    let sign = |px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64| {
        (px - bx) * (ay - by) - (ax - bx) * (py - by)
    };
    let d1 = sign(x, y, x0, y0, x1, y1);
    let d2 = sign(x, y, x1, y1, x2, y2);
    let d3 = sign(x, y, x2, y2, x0, y0);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

fn pactl(args: &[&str]) -> Option<String> {
    let out = Command::new("pactl").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn parse_volume(out: &str) -> Option<u32> {
    // "Volume: front-left: 52428 /  80% / -6.02 dB, ..." → first percent.
    let pct_pos = out.find('%')?;
    let digits: String = out[..pct_pos]
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || c.is_whitespace())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.trim().parse().ok()
}

fn query() -> VolumeStatus {
    let mut status = VolumeStatus::default();
    // Sinks list (skip monitors) + default sink.
    if let Some(out) = pactl(&["list", "short", "sinks"]) {
        status.sinks = out
            .lines()
            .filter_map(|l| l.split_whitespace().nth(1))
            .filter(|n| !n.contains(".monitor"))
            .map(str::to_string)
            .collect();
    }
    if let Some(out) = pactl(&["get-default-sink"]) {
        status.default_sink = out.lines().next().unwrap_or("").trim().to_string();
    }
    if let Some(out) = pactl(&["get-sink-volume", "@DEFAULT_SINK@"]) {
        status.volume = parse_volume(&out).unwrap_or(0);
        status.available = true;
    }
    if let Some(out) = pactl(&["get-sink-mute", "@DEFAULT_SINK@"]) {
        status.muted = out.contains("yes");
    }
    status
}

pub fn set_volume(pct: u32) {
    let _ = pactl(&["set-sink-volume", "@DEFAULT_SINK@", &format!("{pct}%")]);
}

pub fn set_muted(muted: bool) {
    let _ = pactl(&[
        "set-sink-mute",
        "@DEFAULT_SINK@",
        if muted { "1" } else { "0" },
    ]);
}

pub fn set_default_sink(name: &str) {
    let _ = pactl(&["set-default-sink", name]);
}

/// Poll every 2 s and push status to the panel + popup.
pub fn start(panel: &Panel, popup: &Popup) {
    let _ = panel.set_volume_img(Image::from_rgba8(speaker_icon(0, false)));
    let weak_panel = panel.as_weak();
    let weak_popup = popup.as_weak();
    thread::spawn(move || {
        loop {
            let status = query();
            let img = speaker_icon(status.volume.min(100) as u8, status.muted);
            let label: SharedString = if status.available {
                format!("{}%", status.volume).into()
            } else {
                "".into()
            };
            let sink_index = status
                .sinks
                .iter()
                .position(|s| *s == status.default_sink)
                .unwrap_or(0) as i32;
            let sinks: Vec<slint::SharedString> =
                status.sinks.iter().map(|s| s.as_str().into()).collect();
            let heading: SharedString = "Volume".into();
            let _ = weak_panel.upgrade_in_event_loop({
                let label = label.clone();
                move |panel| {
                    panel.set_volume_img(Image::from_rgba8(img));
                    panel.set_volume_label(label);
                }
            });
            let _ = weak_popup.upgrade_in_event_loop({
                let (sinks, heading) = (sinks.clone(), heading.clone());
                move |popup| {
                    // Only touch popup state in volume mode so the WiFi
                    // popup's heading/detail aren't clobbered.
                    if popup.get_mode() == 1 {
                        popup.set_heading(heading);
                        popup.set_volume(status.volume as f32);
                        popup.set_muted(status.muted);
                        popup.set_audio_ok(status.available);
                        popup.set_sinks(slint::ModelRc::new(slint::VecModel::from(sinks)));
                        popup.set_sink_index(sink_index);
                    }
                }
            });
            thread::sleep(Duration::from_secs(2));
        }
    });
}
