//! WiFi status for the panel tray: polls NetworkManager via nmcli/iw/ip and
//! generates the signal icon procedurally (white pixels, tinted by Slint).

use std::{process::Command, thread, time::Duration};

use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer};

use crate::{Panel, Popup, Settings};

pub struct WifiStatus {
    pub connected: bool,
    pub ssid: String,
    pub level: u8,
    pub ip: String,
}

/// Rasterize a `size`×`size` white icon buffer; Slint's `colorize` applies the
/// theme color. Returns the pixel buffer (Send) so the `Image` can be built
/// inside the UI thread's event-loop closure.
fn icon(size: u32, draw: impl Fn(f64, f64) -> bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(size, size);
    let px = buf.make_mut_slice();
    for y in 0..size as usize {
        for x in 0..size as usize {
            let on = draw(x as f64 + 0.5, y as f64 + 0.5);
            px[y * size as usize + x] = Rgba8Pixel {
                r: 255,
                g: 255,
                b: 255,
                a: if on { 255 } else { 0 },
            };
        }
    }
    buf
}

/// Classic wifi arcs + dot. `level` 0-3 selects how many arcs are lit.
pub fn wifi_icon(level: u8) -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    let (cx, cy) = (12.0, 20.5);
    icon(S, move |x, y| {
        // dot
        let d = ((x - cx).powi(2) + (y - (cy - 1.0)).powi(2)).sqrt();
        if d <= 2.2 {
            return true;
        }
        let dx = x - cx;
        let dy = y - cy;
        let dist = (dx * dx + dy * dy).sqrt();
        if !(4.0..=11.5).contains(&dist) || dy > -1.0 {
            return false; // only the upward fan
        }
        let angle = dy.atan2(dx); // -pi..pi, up is -pi/2
        if !(-2.4..=-0.75).contains(&angle) {
            return false;
        }
        // three arcs at increasing radius; level selects the outermost lit
        let arc = ((dist - 5.0) / 3.0).round() as i32; // 0,1,2 → radii ~5,8,11
        arc >= 0 && arc < level.min(3) as i32
    })
}

/// Simple gear: ring body plus eight teeth.
pub fn gear_icon() -> SharedPixelBuffer<Rgba8Pixel> {
    const S: u32 = 24;
    icon(S, |x, y| {
        let dx = x - 12.0;
        let dy = y - 12.0;
        let dist = (dx * dx + dy * dy).sqrt();
        if (5.5..=8.5).contains(&dist) {
            return true; // ring body
        }
        if !(8.5..=11.0).contains(&dist) {
            return false;
        }
        // teeth: eight 45° sectors
        let angle = dy.atan2(dx).rem_euclid(std::f64::consts::TAU);
        (angle / (std::f64::consts::TAU / 8.0)).fract() < 0.45
    })
}

fn sh(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

fn query() -> WifiStatus {
    let mut status = WifiStatus {
        connected: false,
        ssid: String::new(),
        level: 0,
        ip: String::new(),
    };
    let mut dev = String::from("wlan0");
    // Active connection names look like "SSID:802-11-wireless:wlan0".
    if let Some(out) = sh(
        "nmcli",
        &["-t", "-f", "NAME,TYPE,DEVICE", "connection", "show", "--active"],
    ) {
        for line in out.lines() {
            let mut parts = line.split(':');
            let (Some(name), Some(kind), Some(device)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            if (kind == "wifi" || kind.starts_with("802-11")) && !name.is_empty() {
                status.connected = true;
                status.ssid = name.to_string();
                if !device.is_empty() {
                    dev = device.to_string();
                }
                break;
            }
        }
    }
    if !status.connected {
        return status;
    }
    // Signal strength → 1-3 bars; also gives the real SSID (the nmcli
    // connection name is only a profile label and can differ).
    if let Some(out) = sh("iw", &["dev", &dev, "link"]) {
        for line in out.lines() {
            let line = line.trim();
            if let Some(ssid) = line.strip_prefix("SSID:") {
                let ssid = ssid.trim();
                if !ssid.is_empty() {
                    status.ssid = ssid.to_string();
                }
            }
            if let Some(rest) = line.strip_prefix("signal:") {
                if let Some(dbm) = rest
                    .trim()
                    .trim_end_matches(" dBm")
                    .trim()
                    .parse::<i32>()
                    .ok()
                {
                    status.level = if dbm >= -50 {
                        3
                    } else if dbm >= -65 {
                        2
                    } else {
                        1
                    };
                }
            }
        }
    }
    if status.level == 0 {
        status.level = 1;
    }
    // IPv4 address.
    if let Some(out) = sh("ip", &["-4", "-o", "addr", "show", &dev]) {
        for line in out.lines() {
            if let Some(rest) = line.split_whitespace().nth(3) {
                status.ip = rest.split('/').next().unwrap_or(rest).to_string();
            }
        }
    }
    status
}

/// Poll every 10 s and push status to the panel + popup. Icons are white; Slint colorizes them.
pub fn start(panel: &Panel, popup: &Popup, settings: &Settings) {
    let _ = panel.set_wifi_img(Image::from_rgba8(wifi_icon(0)));
    let _ = panel.set_settings_img(Image::from_rgba8(gear_icon()));
    let _ = popup.set_heading("WiFi".into());
    let _ = popup.set_detail("Checking…".into());
    let weak_panel = panel.as_weak();
    let weak_popup = popup.as_weak();
    let weak_settings = settings.as_weak();
    thread::spawn(move || {
        loop {
            let status = query();
            let img = wifi_icon(if status.connected { status.level } else { 0 });
            let connected = status.connected;
            let label: slint::SharedString = if connected {
                status.ssid.clone().into()
            } else {
                "WiFi".into()
            };
            let heading: slint::SharedString = if connected {
                format!("WiFi — {}", status.ssid).into()
            } else {
                "WiFi".into()
            };
            let detail: slint::SharedString = if connected {
                format!("Connected · {}", status.ip).into()
            } else {
                "Not connected".into()
            };
            let settings_detail: slint::SharedString = if connected {
                format!("{} — {}", status.ssid, status.ip).into()
            } else {
                "Not connected".into()
            };
            let _ = weak_panel.upgrade_in_event_loop({
                let label = label.clone();
                move |panel| {
                    panel.set_wifi_connected(connected);
                    panel.set_wifi_img(Image::from_rgba8(img));
                    panel.set_wifi_label(label);
                }
            });
            let _ = weak_popup.upgrade_in_event_loop({
                let (heading, detail) = (heading.clone(), detail.clone());
                move |popup| {
                    popup.set_heading(heading);
                    popup.set_detail(detail);
                }
            });
            let _ = weak_settings.upgrade_in_event_loop(move |s| {
                s.set_wifi_detail(settings_detail);
            });
            thread::sleep(Duration::from_secs(10));
        }
    });
}
