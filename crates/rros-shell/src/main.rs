mod apps;
mod ipc;
mod volume;
mod wifi;

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use rros_ipc::{Command, WindowState};
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};

slint::include_modules!();

/// Shell windows share this app ID; the compositor tells them apart by title.
pub const SHELL_APP_ID: &str = "org.rros.Shell";

fn clock_text() -> SharedString {
    chrono::Local::now()
        .format("%a %-d %b  %H:%M")
        .to_string()
        .into()
}

fn config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn settings_file() -> Option<PathBuf> {
    config_dir().map(|dir| dir.join("rros/settings.conf"))
}

const TASKBAR_HEIGHT_MIN: f32 = 32.0;
const TASKBAR_HEIGHT_MAX: f32 = 128.0;
const TASKBAR_TEXT_SCALE_MIN: f32 = 0.75;
const TASKBAR_TEXT_SCALE_MAX: f32 = 1.5;

/// Preferences persisted in ~/.config/rros/settings.conf. A taskbar height of
/// 0 means "automatic" (follow the current touch/mouse panel metrics).
#[derive(Clone, Copy)]
struct Prefs {
    accent: i32,
    wallpaper: i32,
    ffwm: bool,
    dark: bool,
    vnc: bool,
    taskbar_height: f32,
    taskbar_text_scale: f32,
}

fn parse_prefs(text: &str) -> Prefs {
    let mut prefs = Prefs {
        accent: 0,
        wallpaper: 0,
        ffwm: false,
        dark: true,
        vnc: true,
        taskbar_height: 0.0,
        taskbar_text_scale: 1.0,
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("accent", v) => prefs.accent = v.parse().unwrap_or(0),
            ("wallpaper", v) => prefs.wallpaper = v.parse().unwrap_or(0),
            ("focus_follows_mouse", "1" | "true") => prefs.ffwm = true,
            ("dark", "0" | "false") => prefs.dark = false,
            ("vnc", "0" | "false" | "off") => prefs.vnc = false,
            ("taskbar_height", v) => {
                let height = v.parse::<f32>().unwrap_or(0.0);
                prefs.taskbar_height = if height.is_finite() && height > 0.0 {
                    height.clamp(TASKBAR_HEIGHT_MIN, TASKBAR_HEIGHT_MAX)
                } else {
                    0.0
                };
            }
            ("taskbar_text_scale", v) => {
                let scale = v.parse::<f32>().unwrap_or(1.0);
                prefs.taskbar_text_scale = if scale.is_finite() {
                    scale.clamp(TASKBAR_TEXT_SCALE_MIN, TASKBAR_TEXT_SCALE_MAX)
                } else {
                    1.0
                };
            }
            _ => {}
        }
    }
    prefs
}

fn load_prefs() -> Prefs {
    let text = settings_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    parse_prefs(&text)
}

fn atomic_write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("rros-tmp");
    std::fs::write(&tmp, text)?;
    if let Err(err) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

/// Updates the keys rros-shell owns while preserving comments and keys owned
/// by other tools (notably the Control Center).
fn save_prefs_to(path: &Path, prefs: Prefs) {
    let values = [
        ("accent", prefs.accent.to_string()),
        ("wallpaper", prefs.wallpaper.to_string()),
        ("focus_follows_mouse", (prefs.ffwm as u8).to_string()),
        ("dark", (prefs.dark as u8).to_string()),
        ("vnc", (prefs.vnc as u8).to_string()),
        ("taskbar_height", prefs.taskbar_height.to_string()),
        ("taskbar_text_scale", prefs.taskbar_text_scale.to_string()),
    ];
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    for (key, value) in values {
        let pair = format!("{key}={value}");
        let mut found = false;
        for line in &mut lines {
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == key) {
                *line = pair.clone();
                found = true;
            }
        }
        if !found {
            lines.push(pair);
        }
    }
    let mut text = lines.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    let _ = atomic_write(path, &text);
}

fn save_prefs(prefs: Prefs) {
    if let Some(path) = settings_file() {
        save_prefs_to(&path, prefs);
    }
}

/// Sets `key = value` inside the `[Settings]` group of a GTK-style ini file,
/// preserving all other content.
fn set_ini_key(path: &PathBuf, key: &str, value: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let mut section = None;
    for (i, line) in lines.iter().enumerate() {
        if line.trim().eq_ignore_ascii_case("[settings]") {
            let mut end = lines.len();
            for (j, next) in lines.iter().enumerate().skip(i + 1) {
                if next.trim_start().starts_with('[') {
                    end = j;
                    break;
                }
            }
            section = Some((i, end));
            break;
        }
    }
    let pair = format!("{key}={value}");
    let mut out = String::new();
    match section {
        Some((header, end)) => {
            let mut replaced = false;
            for (i, line) in lines.iter().enumerate() {
                if !replaced && i > header && i < end {
                    if let Some((k, _)) = line.split_once('=') {
                        if k.trim() == key {
                            out.push_str(&pair);
                            out.push('\n');
                            replaced = true;
                            continue;
                        }
                    }
                }
                out.push_str(line);
                out.push('\n');
            }
            if !replaced {
                // Insert the key directly under the [Settings] header.
                out.clear();
                for (i, line) in lines.iter().enumerate() {
                    out.push_str(line);
                    out.push('\n');
                    if i == header {
                        out.push_str(&pair);
                        out.push('\n');
                    }
                }
            }
        }
        None => {
            for line in &lines {
                out.push_str(line);
                out.push('\n');
            }
            out.push_str("[Settings]\n");
            out.push_str(&pair);
            out.push('\n');
        }
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, out);
}

/// Propagates the dark-mode preference to GTK3/GTK4 apps (read at app launch)
/// and to Chromium via the flag file consumed by /etc/chromium.d/.
fn apply_dark(dark: bool) {
    let Some(dir) = config_dir() else {
        return;
    };
    set_ini_key(
        &dir.join("gtk-3.0/settings.ini"),
        "gtk-application-prefer-dark-theme",
        if dark { "1" } else { "0" },
    );
    set_ini_key(
        &dir.join("gtk-4.0/settings.ini"),
        "color-scheme",
        if dark { "prefer-dark" } else { "prefer-light" },
    );
    let rros = dir.join("rros");
    let _ = std::fs::create_dir_all(&rros);
    let _ = std::fs::write(rros.join("dark-mode"), if dark { "1" } else { "0" });
}

fn main() -> Result<(), slint::PlatformError> {
    let panel = Panel::new()?;
    slint::set_xdg_app_id(SHELL_APP_ID)?;
    let launcher = Launcher::new()?;
    let popup = Popup::new()?;
    let settings_win = Settings::new()?;

    panel.set_clock(clock_text());
    let clock_timer = Timer::default();
    let weak_panel = panel.as_weak();
    clock_timer.start(TimerMode::Repeated, Duration::from_secs(2), move || {
        if let Some(panel) = weak_panel.upgrade() {
            panel.set_clock(clock_text());
        }
    });

    let prefs = Rc::new(RefCell::new(load_prefs()));
    {
        let p = *prefs.borrow();
        settings_win.set_accent(p.accent);
        settings_win.set_wallpaper(p.wallpaper);
        settings_win.set_ffwm(p.ffwm);
        settings_win.set_vnc(p.vnc);
        apply_dark(p.dark);
        panel.set_dark(p.dark);
        panel.set_taskbar_height(p.taskbar_height);
        panel.set_taskbar_text_scale(p.taskbar_text_scale);
    }

    let weak_panel = panel.as_weak();
    let compositor = ipc::Compositor::connect(move |windows| {
        let _ = weak_panel.upgrade_in_event_loop(move |panel| {
            let tasks: Vec<TaskItem> = windows
                .into_iter()
                .map(|w| TaskItem {
                    id: w.id as i32,
                    title: if w.title.is_empty() {
                        w.app_id
                    } else {
                        w.title
                    }
                    .into(),
                    focused: w.state == WindowState::Focused,
                    minimized: w.state == WindowState::Minimized,
                })
                .collect();
            panel.set_tasks(ModelRc::new(VecModel::from(tasks)));
        });
    });
    // Re-assert persisted compositor settings (covers a shell restart).
    {
        let p = *prefs.borrow();
        compositor.send(Command::SetWallpaper(p.wallpaper as u8));
        compositor.send(Command::SetFocusFollowsMouse(p.ffwm));
    }
    panel.on_task_clicked({
        let compositor = compositor.clone();
        move |id| compositor.send(Command::Toggle(id as u64))
    });

    // --- WiFi + volume tray, shared popup -------------------------------
    wifi::start(&panel, &popup, &settings_win);
    volume::start(&panel, &popup);

    let open_popup = {
        let (weak_panel, weak_popup) = (panel.as_weak(), popup.as_weak());
        Rc::new(move |mode: i32| {
            let (panel, popup) = (weak_panel.unwrap(), weak_popup.unwrap());
            let was_open = panel.get_wifi_open() || panel.get_volume_open();
            let same_mode = popup.get_mode() == mode;
            let open = !(was_open && same_mode);
            panel.set_wifi_open(open && mode == 0);
            panel.set_volume_open(open && mode == 1);
            popup.set_mode(mode);
            if open {
                let _ = popup.show();
            } else {
                let _ = popup.hide();
            }
        })
    };
    panel.on_wifi_clicked({
        let open_popup = open_popup.clone();
        move || open_popup(0)
    });
    panel.on_volume_clicked({
        let open_popup = open_popup.clone();
        move || open_popup(1)
    });

    // Volume popup actions → pactl.
    let last_volume_apply = Rc::new(std::cell::Cell::new(
        std::time::Instant::now() - Duration::from_secs(1),
    ));
    popup.on_volume_changed({
        let last = last_volume_apply.clone();
        move |v| {
            // Throttle: Slider fires continuously while dragging.
            if last.get().elapsed() >= Duration::from_millis(200) {
                last.set(std::time::Instant::now());
                volume::set_volume(v.round().clamp(0.0, 100.0) as u32);
            }
        }
    });
    popup.on_volume_released(move |v| {
        volume::set_volume(v.round().clamp(0.0, 100.0) as u32);
    });
    popup.on_mute_toggled({
        let weak_popup = popup.as_weak();
        move || {
            if let Some(popup) = weak_popup.upgrade() {
                volume::set_muted(!popup.get_muted());
            }
        }
    });
    popup.on_sink_selected(move |name| {
        volume::set_default_sink(&name);
    });

    // --- Settings window ---------------------------------------------------
    let settings_open = Rc::new(std::cell::Cell::new(false));
    let weak_settings = settings_win.as_weak();
    let toggle_settings = {
        let weak_settings = settings_win.as_weak();
        let settings_open = settings_open.clone();
        Rc::new(move || {
            if let Some(w) = weak_settings.upgrade() {
                if settings_open.get() {
                    let _ = w.hide();
                    settings_open.set(false);
                } else {
                    let _ = w.show();
                    settings_open.set(true);
                }
            }
        })
    };

    let close_popup = Rc::new({
        let weak_popup = popup.as_weak();
        let weak_panel = panel.as_weak();
        move || {
            if let Some(popup) = weak_popup.upgrade() {
                let _ = popup.hide();
            }
            if let Some(panel) = weak_panel.upgrade() {
                panel.set_wifi_open(false);
                panel.set_volume_open(false);
            }
        }
    });
    popup.on_dismiss({
        let close_popup = close_popup.clone();
        move || close_popup()
    });
    popup.on_settings_clicked({
        let close_popup = close_popup.clone();
        let toggle_settings = toggle_settings.clone();
        move || {
            close_popup();
            toggle_settings();
        }
    });

    panel.on_settings_clicked({
        let toggle = toggle_settings.clone();
        move || toggle()
    });

    let save = prefs.clone();
    settings_win.on_accent_changed(move |i| {
        let mut p = save.borrow_mut();
        p.accent = i;
        save_prefs(*p);
    });
    let save = prefs.clone();
    let compositor2 = compositor.clone();
    settings_win.on_wallpaper_changed(move |i| {
        compositor2.send(Command::SetWallpaper(i as u8));
        let mut p = save.borrow_mut();
        p.wallpaper = i;
        save_prefs(*p);
    });
    let save = prefs.clone();
    let compositor3 = compositor.clone();
    settings_win.on_ffwm_changed(move |on| {
        compositor3.send(Command::SetFocusFollowsMouse(on));
        let mut p = save.borrow_mut();
        p.ffwm = on;
        save_prefs(*p);
    });
    let on_dark = {
        let prefs = prefs.clone();
        move |dark: bool| {
            let mut p = prefs.borrow_mut();
            p.dark = dark;
            save_prefs(*p);
            apply_dark(dark);
        }
    };
    panel.on_dark_changed(on_dark.clone());
    settings_win.on_dark_changed(on_dark);
    let save = prefs.clone();
    let compositor4 = compositor.clone();
    settings_win.on_vnc_changed(move |on| {
        compositor4.send(Command::SetVnc(on));
        let mut p = save.borrow_mut();
        p.vnc = on;
        save_prefs(*p);
    });
    settings_win.on_network_clicked(move || {
        let _ = std::process::Command::new("sh")
            .arg("-c")
            .arg("lxterminal -e nmtui >/dev/null 2>&1 &")
            .stdin(std::process::Stdio::null())
            .status();
    });
    let dismiss_open = settings_open.clone();
    settings_win.on_dismiss(move || {
        if let Some(w) = weak_settings.upgrade() {
            let _ = w.hide();
        }
        dismiss_open.set(false);
    });

    // Apps are loaded when the launcher opens, so newly installed ones show up without a restart.
    let all_apps: Rc<RefCell<Vec<apps::App>>> = Rc::default();
    let shown: Rc<RefCell<Vec<usize>>> = Rc::default();

    let refresh = {
        let (all_apps, shown, weak) = (all_apps.clone(), shown.clone(), launcher.as_weak());
        move |query: &str| {
            let launcher = weak.unwrap();
            let query = query.to_lowercase();
            let all_apps = all_apps.borrow();
            let mut shown = shown.borrow_mut();
            *shown = (0..all_apps.len())
                .filter(|&i| all_apps[i].name.to_lowercase().contains(&query))
                .collect();
            let entries: Vec<AppEntry> = shown
                .iter()
                .map(|&i| {
                    let app = &all_apps[i];
                    let icon = app
                        .icon
                        .as_ref()
                        .and_then(|p| Image::load_from_path(p).ok());
                    AppEntry {
                        name: app.name.clone().into(),
                        has_icon: icon.is_some(),
                        letter: app
                            .name
                            .chars()
                            .next()
                            .unwrap_or('?')
                            .to_uppercase()
                            .to_string()
                            .into(),
                        icon: icon.unwrap_or_default(),
                    }
                })
                .collect();
            launcher.set_apps(ModelRc::new(VecModel::from(entries)));
        }
    };
    let refresh = Rc::new(refresh);

    let set_open = {
        let (weak_panel, weak_launcher, all_apps, refresh) = (
            panel.as_weak(),
            launcher.as_weak(),
            all_apps.clone(),
            refresh.clone(),
        );
        Rc::new(move |open: bool| {
            let (panel, launcher) = (weak_panel.unwrap(), weak_launcher.unwrap());
            panel.set_launcher_open(open);
            if open {
                *all_apps.borrow_mut() = apps::load_apps();
                launcher.set_query("".into());
                refresh("");
                let _ = launcher.show();
            } else {
                let _ = launcher.hide();
                launcher.set_apps(ModelRc::default());
            }
        })
    };

    let toggle = set_open.clone();
    let weak_panel = panel.as_weak();
    let click_toggle = toggle.clone();
    panel.on_launcher_clicked(move || click_toggle(!weak_panel.unwrap().get_launcher_open()));
    let close = set_open.clone();
    launcher.on_dismiss(move || close(false));
    launcher.on_query_edited(move |query| refresh(&query));
    launcher.on_launch(move |index| {
        let app = shown
            .borrow()
            .get(index as usize)
            .map(|&i| all_apps.borrow()[i].clone());
        if let Some(app) = app {
            apps::launch(&app);
        }
        set_open(false);
    });

    if std::env::args().any(|arg| arg == "--open-launcher") {
        let open = toggle.clone();
        Timer::single_shot(Duration::from_millis(500), move || open(true));
    }

    panel.run()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_taskbar_prefs_with_defaults_and_clamps() {
        let prefs = parse_prefs("taskbar_height=56\ntaskbar_text_scale=1.25\n");
        assert_eq!(prefs.taskbar_height, 56.0);
        assert_eq!(prefs.taskbar_text_scale, 1.25);

        let auto = parse_prefs("taskbar_height=0\ntaskbar_text_scale=bad\n");
        assert_eq!(auto.taskbar_height, 0.0);
        assert_eq!(auto.taskbar_text_scale, 1.0);

        let clamped = parse_prefs("taskbar_height=999\ntaskbar_text_scale=0.1\n");
        assert_eq!(clamped.taskbar_height, TASKBAR_HEIGHT_MAX);
        assert_eq!(clamped.taskbar_text_scale, TASKBAR_TEXT_SCALE_MIN);
    }

    #[test]
    fn save_prefs_preserves_unknown_keys() {
        let path =
            std::env::temp_dir().join(format!("rros-shell-save-prefs-{}.conf", std::process::id()));
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, "# keep me\ncustom_key=keep\naccent=1\n").unwrap();

        save_prefs_to(
            &path,
            Prefs {
                accent: 3,
                wallpaper: 2,
                ffwm: true,
                dark: false,
                vnc: true,
                taskbar_height: 56.0,
                taskbar_text_scale: 1.25,
            },
        );

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me\n"));
        assert!(text.contains("custom_key=keep\n"));
        assert!(text.contains("accent=3\n"));
        assert!(text.contains("taskbar_height=56\n"));
        assert!(text.contains("taskbar_text_scale=1.25\n"));
        assert!(!text.contains("accent=1\n"));
        let _ = std::fs::remove_file(&path);
    }
}
