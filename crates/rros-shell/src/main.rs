mod apps;
mod icons;
mod ipc;
mod volume;
mod wifi;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use rros_ipc::{Command, WindowInfo, WindowState};
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};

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
    taskbar_fallback_icon: i32,
    taskbar_style: i32,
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
        taskbar_fallback_icon: 0,
        taskbar_style: 0,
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
            ("taskbar_fallback_icon", v) => {
                prefs.taskbar_fallback_icon = v.parse::<i32>().unwrap_or(0).clamp(0, 4);
            }
            ("taskbar_style", v) => {
                prefs.taskbar_style = v.parse::<i32>().unwrap_or(0).clamp(0, 1);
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

/// Taskbar pins: comma-separated desktop IDs in `taskbar_pins`.
fn parse_pins(text: &str) -> Vec<String> {
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=')
            && key.trim() == "taskbar_pins"
        {
            return value
                .split(',')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    Vec::new()
}

fn load_pins() -> Vec<String> {
    let text = settings_file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    parse_pins(&text)
}

/// Sets `pairs` in the key=value file at `path`, preserving comments and
/// keys owned by other tools.
fn set_keys(path: &Path, pairs: &[(&str, String)]) {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines: Vec<String> = existing.lines().map(str::to_string).collect();
    for (key, value) in pairs {
        let pair = format!("{key}={value}");
        let mut found = false;
        for line in &mut lines {
            if line.split_once('=').is_some_and(|(k, _)| k.trim() == *key) {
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

/// Updates the keys rros-shell owns while preserving comments and keys owned
/// by other tools (notably the Control Center).
fn save_prefs_to(path: &Path, prefs: Prefs) {
    set_keys(
        path,
        &[
            ("accent", prefs.accent.to_string()),
            ("wallpaper", prefs.wallpaper.to_string()),
            ("focus_follows_mouse", (prefs.ffwm as u8).to_string()),
            ("dark", (prefs.dark as u8).to_string()),
            ("vnc", (prefs.vnc as u8).to_string()),
            ("taskbar_height", prefs.taskbar_height.to_string()),
            ("taskbar_text_scale", prefs.taskbar_text_scale.to_string()),
            (
                "taskbar_fallback_icon",
                prefs.taskbar_fallback_icon.to_string(),
            ),
            ("taskbar_style", prefs.taskbar_style.to_string()),
        ],
    );
}

fn save_prefs(prefs: Prefs) {
    if let Some(path) = settings_file() {
        save_prefs_to(&path, prefs);
    }
}

fn save_pins(pins: &[String]) {
    if let Some(path) = settings_file() {
        set_keys(&path, &[("taskbar_pins", pins.join(","))]);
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
                if !replaced
                    && i > header
                    && i < end
                    && let Some((k, _)) = line.split_once('=')
                    && k.trim() == key
                {
                    out.push_str(&pair);
                    out.push('\n');
                    replaced = true;
                    continue;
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

// --- Taskbar rows -----------------------------------------------------

/// Deliveries from background threads into the UI thread, drained by a timer.
enum UiJob {
    Windows(Vec<WindowInfo>),
    IndexReady(Arc<apps::AppIndex>),
    /// Compositor saw a press outside the shell popup; close it.
    DismissPopup,
}

/// Identity and state behind one taskbar row; the Slint `TaskItem` shown for
/// it is rebuilt only when this changes.
#[derive(Clone, PartialEq)]
struct TaskRow {
    /// Resolved app (launch target and .desktop icon); `None` for app IDs
    /// that matched nothing, which fall back to the drawn glyph.
    app: Option<apps::App>,
    /// Menu heading; the app name, or the raw app ID when unresolved.
    name: String,
    /// Window IDs with their states and maximized flag, in ID order. Empty
    /// for pinned-only rows.
    windows: Vec<(u64, WindowState, bool)>,
    /// Every window in the group is minimized (dims the icon).
    minimized: bool,
    running: bool,
    pinned: bool,
}

impl TaskRow {
    /// The window menu actions apply to: the focused one, else the lowest ID.
    fn primary(&self) -> Option<u64> {
        self.windows
            .iter()
            .find(|(_, state, _)| *state == WindowState::Focused)
            .or_else(|| self.windows.first())
            .map(|(id, ..)| *id)
    }

    fn primary_minimized(&self) -> bool {
        self.primary()
            .and_then(|id| self.windows.iter().find(|(w, ..)| *w == id))
            .is_some_and(|(_, state, _)| *state == WindowState::Minimized)
    }

    fn primary_maximized(&self) -> bool {
        self.primary()
            .and_then(|id| self.windows.iter().find(|(w, ..)| *w == id))
            .is_some_and(|(.., maximized)| *maximized)
    }

    fn focused(&self) -> bool {
        self.windows
            .iter()
            .any(|(_, state, _)| *state == WindowState::Focused)
    }

    /// The ID stored in `taskbar_pins` for this row.
    fn pin_id(&self) -> String {
        self.app
            .as_ref()
            .map(|app| app.id.clone())
            .unwrap_or_else(|| self.name.clone())
    }
}

/// Taskbar state owned by the UI thread; `windows` is the last list received.
#[derive(Default)]
struct TaskState {
    windows: Vec<WindowInfo>,
    rows: Vec<TaskRow>,
    /// Wayland app ID → resolved app; misses are cached too.
    resolved: HashMap<String, Option<apps::App>>,
}

/// Groups app windows into taskbar rows: pinned apps first in pin order
/// (running or not), then unpinned running groups by lowest window ID.
fn build_rows(
    windows: &[WindowInfo],
    pins: &[String],
    index: Option<&apps::AppIndex>,
    resolved: &mut HashMap<String, Option<apps::App>>,
) -> Vec<TaskRow> {
    let mut resolve = |app_id: &str| -> Option<apps::App> {
        resolved
            .entry(app_id.to_string())
            .or_insert_with(|| index.and_then(|i| i.find(app_id).cloned()))
            .clone()
    };
    let mut rows: Vec<TaskRow> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for w in windows {
        let app = resolve(&w.app_id);
        let key = app
            .as_ref()
            .map(|a| a.id.clone())
            .unwrap_or_else(|| w.app_id.clone());
        let idx = match by_key.get(&key) {
            Some(&i) => i,
            None => {
                rows.push(TaskRow {
                    name: app
                        .as_ref()
                        .map(|a| a.name.clone())
                        .unwrap_or_else(|| w.app_id.clone()),
                    app,
                    windows: Vec::new(),
                    minimized: true,
                    running: true,
                    pinned: false,
                });
                by_key.insert(key, rows.len() - 1);
                rows.len() - 1
            }
        };
        let row = &mut rows[idx];
        row.windows.push((w.id, w.state, w.maximized));
        row.minimized &= w.state == WindowState::Minimized;
    }
    // Pinned rows in pin order; running groups move to their pin slot.
    let mut out: Vec<TaskRow> = Vec::with_capacity(rows.len() + pins.len());
    for pin in pins {
        if let Some(pos) = rows
            .iter()
            .position(|r| r.app.as_ref().is_some_and(|a| a.id == *pin) || r.name == *pin)
        {
            let mut row = rows.remove(pos);
            row.pinned = true;
            out.push(row);
        } else {
            let app = resolve(pin);
            out.push(TaskRow {
                name: app
                    .as_ref()
                    .map(|a| a.name.clone())
                    .unwrap_or_else(|| pin.clone()),
                app,
                windows: Vec::new(),
                minimized: false,
                running: false,
                pinned: true,
            });
        }
    }
    out.extend(rows);
    out
}

fn task_item(row: &TaskRow, fallback: &Image) -> TaskItem {
    let icon = row
        .app
        .as_ref()
        .and_then(|app| app.icon.as_ref())
        .and_then(|path| Image::load_from_path(path).ok());
    TaskItem {
        icon: icon.clone().unwrap_or_else(|| fallback.clone()),
        tint: icon.is_none(),
        focused: row.focused(),
        minimized: row.minimized,
        running: row.running,
        count: row.windows.len() as i32,
    }
}

/// Loads the app index off the UI thread and announces it via `UiJob`.
fn spawn_index_load(index: &apps::SharedIndex, ui_tx: &mpsc::Sender<UiJob>) {
    let (index, ui_tx) = (index.clone(), ui_tx.clone());
    thread::spawn(move || {
        let loaded = Arc::new(apps::AppIndex::load());
        *index.lock().unwrap() = Some(loaded.clone());
        let _ = ui_tx.send(UiJob::IndexReady(loaded));
    });
}

fn app_entry(app: &apps::App) -> AppEntry {
    let icon = app
        .icon
        .as_ref()
        .and_then(|path| Image::load_from_path(path).ok());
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
        panel.set_taskbar_style(p.taskbar_style);
    }

    // --- Taskbar: grouped icon rows ------------------------------------
    let fallback_img =
        Image::from_rgba8(icons::fallback_icon(prefs.borrow().taskbar_fallback_icon));
    let task_model = Rc::new(VecModel::<TaskItem>::default());
    panel.set_tasks(task_model.clone().into());
    let task_state = Rc::new(RefCell::new(TaskState::default()));
    let app_index: apps::SharedIndex = Arc::new(Mutex::new(None));
    let pins = Rc::new(RefCell::new(load_pins()));
    let reloading_index = Rc::new(Cell::new(false));
    let (ui_tx, ui_rx) = mpsc::channel::<UiJob>();

    let rebuild_tasks: Rc<dyn Fn()> = {
        let (task_state, task_model, pins, app_index, fallback_img, ui_tx, reloading_index) = (
            task_state.clone(),
            task_model.clone(),
            pins.clone(),
            app_index.clone(),
            fallback_img.clone(),
            ui_tx.clone(),
            reloading_index.clone(),
        );
        Rc::new(move || {
            let st = &mut *task_state.borrow_mut();
            let index = app_index.lock().unwrap().clone();
            let rows = build_rows(
                &st.windows,
                &pins.borrow(),
                index.as_deref(),
                &mut st.resolved,
            );
            while task_model.row_count() > rows.len() {
                task_model.remove(task_model.row_count() - 1);
            }
            for (i, row) in rows.iter().enumerate() {
                if i < st.rows.len() && *row == st.rows[i] {
                    continue;
                }
                let item = task_item(row, &fallback_img);
                if i < task_model.row_count() {
                    task_model.set_row_data(i, item);
                } else {
                    task_model.push(item);
                }
            }
            // An unresolved app ID while an applications directory changed
            // means the index is stale; reload it once in the background.
            let stale = rows.iter().any(|row| row.app.is_none() && row.running)
                && index.is_some_and(|i| i.is_stale());
            st.rows = rows;
            if stale && !reloading_index.replace(true) {
                spawn_index_load(&app_index, &ui_tx);
            }
        })
    };

    // The compositor resends the window list on any change, including title
    // edits the icon taskbar ignores; skip updates with an unchanged
    // title-free signature before they reach the UI thread.
    let compositor = ipc::Compositor::connect(
        {
            let ui_tx = ui_tx.clone();
            let last_signature = RefCell::new(String::new());
            move |windows| {
                use std::fmt::Write;
                let mut signature = String::with_capacity(windows.len() * 16);
                for w in &windows {
                    let _ = write!(
                        signature,
                        "{}:{}:{}:{};",
                        w.id, w.state as u8, w.app_id, w.maximized as u8
                    );
                }
                let mut last = last_signature.borrow_mut();
                if signature == *last {
                    return;
                }
                *last = signature;
                drop(last);
                let _ = ui_tx.send(UiJob::Windows(windows));
            }
        },
        {
            let ui_tx = ui_tx.clone();
            move || {
                let _ = ui_tx.send(UiJob::DismissPopup);
            }
        },
    );
    // Re-assert persisted compositor settings (covers a shell restart).
    {
        let p = *prefs.borrow();
        compositor.send(Command::SetWallpaper(p.wallpaper as u8));
        compositor.send(Command::SetFocusFollowsMouse(p.ffwm));
    }
    spawn_index_load(&app_index, &ui_tx);

    // --- WiFi + volume tray, shared popup -------------------------------
    wifi::start(&panel, &popup, &settings_win);
    volume::start(&panel, &popup);

    let popup_visible = Rc::new(Cell::new(false));
    let open_popup = {
        let (weak_panel, weak_popup, popup_visible, compositor) = (
            panel.as_weak(),
            popup.as_weak(),
            popup_visible.clone(),
            compositor.clone(),
        );
        Rc::new(move |mode: i32| {
            let (panel, popup) = (weak_panel.unwrap(), weak_popup.unwrap());
            // Tray modes toggle; the task menu always (re)opens so repeated
            // right-clicks re-anchor instead of closing it.
            let open = mode == 2 || !(popup_visible.get() && popup.get_mode() == mode);
            popup_visible.set(open);
            panel.set_wifi_open(open && mode == 0);
            panel.set_volume_open(open && mode == 1);
            popup.set_mode(mode);
            if open {
                // Mode 2 sets its own anchor first; tray modes always sit at
                // the panel's right edge.
                if mode != 2 {
                    compositor.send(Command::PopupAnchor(-1));
                }
                let _ = popup.show();
            } else {
                // Park, don't hide — see close_popup.
                compositor.send(Command::PopupAnchor(-2));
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
        let (weak_panel, popup_visible, compositor) =
            (panel.as_weak(), popup_visible.clone(), compositor.clone());
        move || {
            if let Some(panel) = weak_panel.upgrade() {
                panel.set_wifi_open(false);
                panel.set_volume_open(false);
            }
            popup_visible.set(false);
            // Park, don't hide: popup.hide() destroys the platform window, and
            // recreating it costs ~2 s. The compositor unmaps it off-screen.
            compositor.send(Command::PopupAnchor(-2));
        }
    });

    // --- Taskbar clicks and the app menu (popup mode 2) ------------------
    panel.on_task_clicked({
        let (compositor, task_state) = (compositor.clone(), task_state.clone());
        move |index| {
            let st = task_state.borrow();
            let Some(row) = st.rows.get(index as usize) else {
                return;
            };
            if row.running {
                if let Some(id) = row.primary() {
                    compositor.send(Command::Toggle(id));
                }
            } else if let Some(app) = &row.app {
                apps::launch(app);
            }
        }
    });

    let menu_row = Rc::new(Cell::new(0usize));
    panel.on_task_menu({
        let (compositor, task_state, menu_row, open_popup, weak_popup) = (
            compositor.clone(),
            task_state.clone(),
            menu_row.clone(),
            open_popup.clone(),
            popup.as_weak(),
        );
        move |index, x| {
            let Some(row) = task_state.borrow().rows.get(index as usize).cloned() else {
                return;
            };
            menu_row.set(index as usize);
            if let Some(popup) = weak_popup.upgrade() {
                popup.set_heading(row.name.clone().into());
                popup.set_menu_pinned(row.pinned);
                popup.set_menu_running(row.running);
                popup.set_menu_minimized(row.primary_minimized());
                popup.set_menu_maximized(row.primary_maximized());
            }
            compositor.send(Command::PopupAnchor(x.round() as i32));
            open_popup(2);
        }
    });

    let toggle_pin = {
        let (pins, rebuild_tasks) = (pins.clone(), rebuild_tasks.clone());
        Rc::new(move |id: &str| {
            {
                let mut pins = pins.borrow_mut();
                if let Some(pos) = pins.iter().position(|p| p == id) {
                    pins.remove(pos);
                } else {
                    pins.push(id.to_string());
                }
                save_pins(&pins);
            }
            rebuild_tasks();
        })
    };

    popup.on_menu_pin({
        let (task_state, menu_row, toggle_pin, close_popup) = (
            task_state.clone(),
            menu_row.clone(),
            toggle_pin.clone(),
            close_popup.clone(),
        );
        move || {
            // The borrow must end before toggle_pin — rebuild_tasks takes
            // borrow_mut and an outstanding borrow panics.
            let row = task_state.borrow().rows.get(menu_row.get()).cloned();
            if let Some(row) = row {
                toggle_pin(&row.pin_id());
            }
            close_popup();
        }
    });
    popup.on_menu_minimize({
        let (task_state, menu_row, compositor, close_popup) = (
            task_state.clone(),
            menu_row.clone(),
            compositor.clone(),
            close_popup.clone(),
        );
        move || {
            let (primary, minimized) = {
                let st = task_state.borrow();
                let row = st.rows.get(menu_row.get());
                (
                    row.and_then(TaskRow::primary),
                    row.is_some_and(TaskRow::primary_minimized),
                )
            };
            if let Some(id) = primary {
                compositor.send(if minimized {
                    Command::Activate(id)
                } else {
                    Command::Minimize(id)
                });
            }
            close_popup();
        }
    });
    popup.on_menu_maximize({
        let (task_state, menu_row, compositor, close_popup) = (
            task_state.clone(),
            menu_row.clone(),
            compositor.clone(),
            close_popup.clone(),
        );
        move || {
            if let Some(id) = task_state
                .borrow()
                .rows
                .get(menu_row.get())
                .and_then(TaskRow::primary)
            {
                compositor.send(Command::Maximize(id));
            }
            close_popup();
        }
    });
    popup.on_menu_close({
        let (task_state, menu_row, compositor, close_popup) = (
            task_state.clone(),
            menu_row.clone(),
            compositor.clone(),
            close_popup.clone(),
        );
        move || {
            if let Some(id) = task_state
                .borrow()
                .rows
                .get(menu_row.get())
                .and_then(TaskRow::primary)
            {
                compositor.send(Command::Close(id));
            }
            close_popup();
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

    panel.on_dismiss({
        let close_popup = close_popup.clone();
        move || close_popup()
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

    // The launcher shares the taskbar's app index. Entries (with decoded
    // icons) are built once per open; searching only filters them.
    let all_apps: Rc<RefCell<Vec<apps::App>>> = Rc::default();
    let all_entries: Rc<RefCell<Vec<AppEntry>>> = Rc::default();
    let shown: Rc<RefCell<Vec<usize>>> = Rc::default();

    let refresh = {
        let (all_apps, all_entries, shown, weak) = (
            all_apps.clone(),
            all_entries.clone(),
            shown.clone(),
            launcher.as_weak(),
        );
        move |query: &str| {
            let launcher = weak.unwrap();
            let query = query.to_lowercase();
            let all_apps = all_apps.borrow();
            let all_entries = all_entries.borrow();
            let mut shown = shown.borrow_mut();
            *shown = (0..all_apps.len())
                .filter(|&i| all_apps[i].name.to_lowercase().contains(&query))
                .collect();
            let entries: Vec<AppEntry> = shown.iter().map(|&i| all_entries[i].clone()).collect();
            launcher.set_apps(ModelRc::new(VecModel::from(entries)));
        }
    };
    let refresh = Rc::new(refresh);

    let set_open = {
        let (
            weak_panel,
            weak_launcher,
            all_apps,
            all_entries,
            refresh,
            app_index,
            ui_tx,
            reloading_index,
            close_popup,
        ) = (
            panel.as_weak(),
            launcher.as_weak(),
            all_apps.clone(),
            all_entries.clone(),
            refresh.clone(),
            app_index.clone(),
            ui_tx.clone(),
            reloading_index.clone(),
            close_popup.clone(),
        );
        Rc::new(move |open: bool| {
            let (panel, launcher) = (weak_panel.unwrap(), weak_launcher.unwrap());
            panel.set_launcher_open(open);
            if open {
                close_popup();
                let index = app_index.lock().unwrap().clone();
                {
                    let apps = index
                        .as_ref()
                        .map(|i| i.apps().to_vec())
                        .unwrap_or_default();
                    *all_entries.borrow_mut() = apps.iter().map(app_entry).collect();
                    *all_apps.borrow_mut() = apps;
                }
                launcher.set_query("".into());
                launcher.set_menu_index(-1);
                refresh("");
                let _ = launcher.show();
                // Pick up installs/removals since the index was built.
                if index.is_some_and(|i| i.is_stale()) && !reloading_index.replace(true) {
                    spawn_index_load(&app_index, &ui_tx);
                }
            } else {
                let _ = launcher.hide();
                launcher.set_apps(ModelRc::default());
                launcher.set_menu_index(-1);
            }
        })
    };

    let toggle = set_open.clone();
    let weak_panel = panel.as_weak();
    let click_toggle = toggle.clone();
    panel.on_launcher_clicked(move || click_toggle(!weak_panel.unwrap().get_launcher_open()));
    let close = set_open.clone();
    launcher.on_dismiss(move || close(false));
    launcher.on_query_edited({
        let refresh = refresh.clone();
        move |query| refresh(&query)
    });
    launcher.on_launch({
        let (shown, all_apps) = (shown.clone(), all_apps.clone());
        move |index| {
            let app = shown
                .borrow()
                .get(index as usize)
                .map(|&i| all_apps.borrow()[i].clone());
            if let Some(app) = app {
                apps::launch(&app);
            }
            set_open(false);
        }
    });

    let launch_app_id = {
        let (shown, all_apps) = (shown.clone(), all_apps.clone());
        move |index: i32| -> Option<String> {
            shown
                .borrow()
                .get(index as usize)
                .and_then(|&i| all_apps.borrow().get(i).map(|app| app.id.clone()))
        }
    };
    launcher.on_pin_menu({
        let (weak_launcher, pins, launch_app_id) =
            (launcher.as_weak(), pins.clone(), launch_app_id.clone());
        move |index, x, y| {
            let Some(id) = launch_app_id(index) else {
                return;
            };
            let pinned = pins.borrow().contains(&id);
            if let Some(launcher) = weak_launcher.upgrade() {
                launcher.set_menu_pinned(pinned);
                launcher.set_menu_x(x);
                launcher.set_menu_y(y);
                launcher.set_menu_index(index);
            }
        }
    });
    launcher.on_pin_toggled(move |index| {
        if let Some(id) = launch_app_id(index) {
            toggle_pin(&id);
        }
    });

    // Drain deliveries from the IPC and index-loader threads.
    let drain = Timer::default();
    {
        let (task_state, rebuild_tasks, reloading_index, all_apps, all_entries) = (
            task_state.clone(),
            rebuild_tasks.clone(),
            reloading_index.clone(),
            all_apps.clone(),
            all_entries.clone(),
        );
        let (refresh, weak_panel, weak_launcher, close_popup) = (
            refresh.clone(),
            panel.as_weak(),
            launcher.as_weak(),
            close_popup.clone(),
        );
        drain.start(TimerMode::Repeated, Duration::from_millis(30), move || {
            let mut new_windows = None;
            let mut new_index = None;
            let mut dismiss = false;
            while let Ok(job) = ui_rx.try_recv() {
                match job {
                    UiJob::Windows(windows) => new_windows = Some(windows),
                    UiJob::IndexReady(index) => new_index = Some(index),
                    UiJob::DismissPopup => dismiss = true,
                }
            }
            if dismiss {
                close_popup();
            }
            if new_windows.is_none() && new_index.is_none() {
                return;
            }
            if let Some(index) = new_index {
                task_state.borrow_mut().resolved.clear();
                reloading_index.set(false);
                if weak_panel.upgrade().is_some_and(|p| p.get_launcher_open()) {
                    *all_apps.borrow_mut() = index.apps().to_vec();
                    *all_entries.borrow_mut() = index.apps().iter().map(app_entry).collect();
                    if let Some(launcher) = weak_launcher.upgrade() {
                        refresh(&launcher.get_query());
                    }
                }
            }
            if let Some(windows) = new_windows {
                task_state.borrow_mut().windows = windows;
            }
            rebuild_tasks();
        });
    }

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

        let style = parse_prefs("taskbar_style=1\n");
        assert_eq!(style.taskbar_style, 1);
        assert_eq!(parse_prefs("taskbar_style=9\n").taskbar_style, 1);
        assert_eq!(parse_prefs("").taskbar_style, 0);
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
                taskbar_fallback_icon: 0,
                taskbar_style: 1,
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

    #[test]
    fn parses_pins_and_fallback_icon() {
        assert_eq!(
            parse_pins("taskbar_pins=chromium, org.foo.Terminal\nother=1\n"),
            vec!["chromium", "org.foo.Terminal"]
        );
        assert!(parse_pins("accent=1\n").is_empty());
        assert_eq!(parse_prefs("").taskbar_fallback_icon, 0);
        assert_eq!(
            parse_prefs("taskbar_fallback_icon=9").taskbar_fallback_icon,
            4
        );
        assert_eq!(
            parse_prefs("taskbar_fallback_icon=bad").taskbar_fallback_icon,
            0
        );
    }
}
