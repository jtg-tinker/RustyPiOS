//! Installed applications, read from freedesktop `.desktop` files.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::SystemTime,
};

#[derive(Debug, Clone, PartialEq)]
pub struct App {
    /// Desktop file stem, e.g. `chromium` for `chromium.desktop`.
    pub id: String,
    pub name: String,
    pub exec: String,
    /// `StartupWMClass`, matched against Wayland app IDs.
    pub wm_class: Option<String>,
    pub icon: Option<PathBuf>,
}

/// `Arc<Mutex<Option<Arc<AppIndex>>>>`: `None` until the background load finishes.
pub type SharedIndex = Arc<Mutex<Option<Arc<AppIndex>>>>;

/// Installed apps plus the mtimes of the directories they were scanned from,
/// so installs/removals are detectable with a re-stat instead of a rescan.
/// Shared by the taskbar (app ID → app) and the launcher.
pub struct AppIndex {
    apps: Vec<App>,
    dir_mtimes: Vec<(PathBuf, Option<SystemTime>)>,
}

impl AppIndex {
    pub fn load() -> Self {
        let dir_mtimes = data_dirs()
            .into_iter()
            .map(|dir| {
                let apps_dir = dir.join("applications");
                let mtime = fs::metadata(&apps_dir).and_then(|m| m.modified()).ok();
                (apps_dir, mtime)
            })
            .collect();
        Self {
            apps: load_apps(),
            dir_mtimes,
        }
    }

    /// Re-stats the `applications` directories; true when one was added,
    /// removed or modified since `load`. Does not notice in-place edits to
    /// an existing `.desktop` file (the directory mtime is unchanged).
    pub fn is_stale(&self) -> bool {
        self.dir_mtimes
            .iter()
            .any(|(dir, mtime)| fs::metadata(dir).and_then(|m| m.modified()).ok() != *mtime)
    }

    /// Wayland app ID → app: desktop ID, case-insensitive ID, then `StartupWMClass`.
    pub fn find(&self, app_id: &str) -> Option<&App> {
        self.apps
            .iter()
            .find(|app| app.id == app_id)
            .or_else(|| {
                self.apps
                    .iter()
                    .find(|app| app.id.eq_ignore_ascii_case(app_id))
            })
            .or_else(|| {
                self.apps.iter().find(|app| {
                    app.wm_class
                        .as_deref()
                        .is_some_and(|class| class.eq_ignore_ascii_case(app_id))
                })
            })
    }

    pub fn apps(&self) -> &[App] {
        &self.apps
    }
}

fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mut dirs = vec![
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share")),
    ];
    let system =
        std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(
        system
            .split(':')
            .filter(|d| !d.is_empty())
            .map(PathBuf::from),
    );
    dirs
}

/// Parses the `[Desktop Entry]` group; returns `None` for entries that should not be listed.
pub fn parse_desktop_entry(id: &str, contents: &str) -> Option<App> {
    let (mut name, mut exec, mut icon, mut wm_class, mut terminal) =
        (None, None, None, None, false);
    let mut in_entry = false;
    for line in contents.lines().map(str::trim) {
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| in_entry) else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("Type", t) if t != "Application" => return None,
            ("NoDisplay" | "Hidden", "true") => return None,
            ("OnlyShowIn", _) => return None,
            ("TryExec", program) if !program_exists(program) => return None,
            ("Name", v) => name = Some(v.to_string()),
            ("Exec", v) => exec = Some(strip_field_codes(v)),
            ("Icon", v) => icon = Some(v.to_string()),
            ("StartupWMClass", v) => wm_class = Some(v.to_string()),
            ("Terminal", v) => terminal = v == "true",
            _ => {}
        }
    }
    let mut exec = exec.filter(|e| !e.is_empty())?;
    if terminal {
        exec = format!("x-terminal-emulator -e {exec}");
    }
    Some(App {
        id: id.to_string(),
        name: name?,
        exec,
        wm_class,
        icon: icon.and_then(|i| find_icon(&i)),
    })
}

fn strip_field_codes(exec: &str) -> String {
    let mut out = String::new();
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            if chars.next() == Some('%') {
                out.push('%');
            }
        } else {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn program_exists(program: &str) -> bool {
    let path = Path::new(program);
    if path.is_absolute() {
        return path.exists();
    }
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(program).exists()))
}

/// Finds a PNG icon (SVG is skipped to avoid pulling in an SVG renderer).
fn find_icon(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return (path.extension().is_some_and(|e| e == "png") && path.exists())
            .then(|| path.to_path_buf());
    }
    const THEMES: [&str; 4] = ["PiXtrix", "hicolor", "Adwaita", "Tango"];
    const SIZES: [&str; 5] = ["64x64", "48x48", "96x96", "128x128", "32x32"];
    const CONTEXTS: [&str; 6] = [
        "apps",
        "categories",
        "devices",
        "places",
        "mimetypes",
        "legacy",
    ];
    for dir in data_dirs() {
        for theme in THEMES {
            for size in SIZES {
                for context in CONTEXTS {
                    let candidate = dir.join(format!("icons/{theme}/{size}/{context}/{name}.png"));
                    if candidate.exists() {
                        return Some(candidate);
                    }
                }
            }
        }
        let pixmap = dir.join(format!("pixmaps/{name}.png"));
        if pixmap.exists() {
            return Some(pixmap);
        }
    }
    None
}

pub fn load_apps() -> Vec<App> {
    let mut seen_files = HashSet::new();
    let mut seen_names = HashSet::new();
    let mut apps = Vec::new();
    for dir in data_dirs() {
        let Ok(entries) = fs::read_dir(dir.join("applications")) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let file_name = entry.file_name();
            if path.extension().is_none_or(|e| e != "desktop") || !seen_files.insert(file_name) {
                continue;
            }
            let Some(app) = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .and_then(|id| {
                    fs::read_to_string(&path)
                        .ok()
                        .and_then(|c| parse_desktop_entry(&id, &c))
                })
            else {
                continue;
            };
            if seen_names.insert(app.name.to_lowercase()) {
                apps.push(app);
            }
        }
    }
    apps.sort_by_key(|a| a.name.to_lowercase());
    apps
}

pub fn launch(app: &App) {
    // `sh` backgrounds the app and exits at once, so the app is reparented and never becomes a zombie.
    let started = Command::new("sh")
        .arg("-c")
        .arg(format!("{} >/dev/null 2>&1 &", app.exec))
        .stdin(Stdio::null())
        .status();
    if let Err(err) = started {
        eprintln!("failed to launch {}: {err}", app.name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_basic_entry() {
        let app = parse_desktop_entry(
            "editor",
            "[Desktop Entry]\nType=Application\nName=Editor\nName[de]=Bearbeiter\nExec=editor --new %U\n\n[Desktop Action x]\nName=Other\n",
        )
        .unwrap();
        assert_eq!(app.id, "editor");
        assert_eq!(app.name, "Editor");
        assert_eq!(app.exec, "editor --new");
    }

    #[test]
    fn skips_hidden_and_desktop_specific_entries() {
        assert!(
            parse_desktop_entry(
                "a",
                "[Desktop Entry]\nType=Application\nName=A\nExec=a\nNoDisplay=true\n"
            )
            .is_none()
        );
        assert!(
            parse_desktop_entry(
                "a",
                "[Desktop Entry]\nType=Application\nName=A\nExec=a\nOnlyShowIn=LXDE;\n"
            )
            .is_none()
        );
        assert!(parse_desktop_entry("a", "[Desktop Entry]\nType=Link\nName=A\nURL=x\n").is_none());
    }

    #[test]
    fn wraps_terminal_apps_and_keeps_literal_percent() {
        let app = parse_desktop_entry(
            "top",
            "[Desktop Entry]\nType=Application\nName=Top\nExec=top -d 100%%\nTerminal=true\n",
        )
        .unwrap();
        assert_eq!(app.exec, "x-terminal-emulator -e top -d 100%");
    }

    #[test]
    fn parses_startup_wm_class() {
        let app = parse_desktop_entry(
            "ed",
            "[Desktop Entry]\nType=Application\nName=E\nExec=e\nStartupWMClass=ed-wm\n",
        )
        .unwrap();
        assert_eq!(app.wm_class.as_deref(), Some("ed-wm"));
    }

    fn test_app(id: &str, wm_class: Option<&str>) -> App {
        App {
            id: id.to_string(),
            name: id.to_string(),
            exec: id.to_string(),
            wm_class: wm_class.map(str::to_string),
            icon: None,
        }
    }

    #[test]
    fn index_matches_id_then_case_then_wm_class() {
        let index = AppIndex {
            apps: vec![test_app("lower", None), test_app("other", Some("wm-other"))],
            dir_mtimes: Vec::new(),
        };
        assert_eq!(index.find("lower").unwrap().id, "lower");
        assert_eq!(index.find("Lower").unwrap().id, "lower");
        assert_eq!(index.find("wm-other").unwrap().id, "other");
        assert_eq!(index.find("WM-OTHER").unwrap().id, "other");
        assert!(index.find("missing").is_none());
    }
}
