//! Line-based protocol between rros-compositor and shell clients over a Unix socket.
//!
//! Compositor -> shell: a window list snapshot, one `W` line per window followed by `E`:
//!   `W\t<id>\t<state>\t<app_id>\t<title>` where state is a flag string: `f` (focused),
//!   `m` (minimized), `z` (maximized), or `-` when none.
//!   Out-of-snapshot event lines: `D` = press outside the shell popup (dismiss it).
//! Shell -> compositor: `activate <id>`, `toggle <id>`, `minimize <id>`, `maximize <id>`,
//!   `close <id>`, `wallpaper <n>`, `ffwm <0|1>`, `vnc <0|1>`, `popup-x <px>`.

use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Focused,
    Minimized,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub id: u64,
    pub state: WindowState,
    pub maximized: bool,
    pub app_id: String,
    pub title: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    /// Focus and raise, restoring if minimized.
    Activate(u64),
    /// Taskbar click: minimize if focused, otherwise activate.
    Toggle(u64),
    Minimize(u64),
    /// Toggle the maximized state.
    Maximize(u64),
    Close(u64),
    /// Wallpaper gradient preset index.
    SetWallpaper(u8),
    /// Focus follows mouse toggle.
    SetFocusFollowsMouse(bool),
    /// VNC screen-sharing on/off (runtime toggle; persisted via settings.conf).
    SetVnc(bool),
    /// Horizontal centre for the shell popup, in output pixels; negative
    /// restores the default position at the panel's right edge.
    PopupAnchor(i32),
}

/// Socket path for the compositor serving the given Wayland display name.
pub fn socket_path(wayland_display: &str) -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").unwrap_or_else(|| "/tmp".into());
    PathBuf::from(runtime).join(format!("rros-{wayland_display}.sock"))
}

fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

pub fn encode_windows(windows: &[WindowInfo]) -> String {
    let mut out = String::new();
    for w in windows {
        let mut state = String::new();
        match w.state {
            WindowState::Normal => {}
            WindowState::Focused => state.push('f'),
            WindowState::Minimized => state.push('m'),
        }
        if w.maximized {
            state.push('z');
        }
        if state.is_empty() {
            state.push('-');
        }
        out.push_str(&format!(
            "W\t{}\t{state}\t{}\t{}\n",
            w.id,
            clean(&w.app_id),
            clean(&w.title)
        ));
    }
    out.push_str("E\n");
    out
}

/// Collects `W` lines; returns the complete list when the `E` line arrives.
#[derive(Default)]
pub struct WindowListDecoder {
    pending: Vec<WindowInfo>,
}

impl WindowListDecoder {
    pub fn feed_line(&mut self, line: &str) -> Option<Vec<WindowInfo>> {
        if line == "E" {
            return Some(std::mem::take(&mut self.pending));
        }
        let mut parts = line.splitn(5, '\t');
        if parts.next() != Some("W") {
            return None;
        }
        let id = parts.next()?.parse().ok()?;
        let state_field = parts.next()?;
        let state = if state_field.contains('f') {
            WindowState::Focused
        } else if state_field.contains('m') {
            WindowState::Minimized
        } else {
            WindowState::Normal
        };
        let app_id = parts.next().unwrap_or_default().to_string();
        let title = parts.next().unwrap_or_default().to_string();
        self.pending.push(WindowInfo {
            id,
            state,
            maximized: state_field.contains('z'),
            app_id,
            title,
        });
        None
    }
}

impl Command {
    pub fn encode(&self) -> String {
        match self {
            Command::Activate(id) => format!("activate {id}\n"),
            Command::Toggle(id) => format!("toggle {id}\n"),
            Command::Minimize(id) => format!("minimize {id}\n"),
            Command::Maximize(id) => format!("maximize {id}\n"),
            Command::Close(id) => format!("close {id}\n"),
            Command::PopupAnchor(x) => format!("popup-x {x}\n"),
            Command::SetWallpaper(n) => format!("wallpaper {n}\n"),
            Command::SetFocusFollowsMouse(on) => format!("ffwm {}\n", *on as u8),
            Command::SetVnc(on) => format!("vnc {}\n", *on as u8),
        }
    }

    pub fn parse(line: &str) -> Option<Command> {
        let (verb, arg) = line.trim().split_once(' ')?;
        match verb {
            "activate" => Some(Command::Activate(arg.parse().ok()?)),
            "toggle" => Some(Command::Toggle(arg.parse().ok()?)),
            "minimize" => Some(Command::Minimize(arg.parse().ok()?)),
            "maximize" => Some(Command::Maximize(arg.parse().ok()?)),
            "close" => Some(Command::Close(arg.parse().ok()?)),
            "popup-x" => Some(Command::PopupAnchor(arg.parse().ok()?)),
            "wallpaper" => Some(Command::SetWallpaper(arg.parse().ok()?)),
            "ffwm" => Some(Command::SetFocusFollowsMouse(matches!(arg, "1" | "true"))),
            "vnc" => Some(Command::SetVnc(matches!(arg, "1" | "true" | "on"))),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_list_round_trip() {
        let windows = vec![
            WindowInfo {
                id: 1,
                state: WindowState::Focused,
                maximized: true,
                app_id: "lxterminal".into(),
                title: "a\tb\nc".into(),
            },
            WindowInfo {
                id: 7,
                state: WindowState::Minimized,
                maximized: false,
                app_id: String::new(),
                title: String::new(),
            },
        ];
        let mut decoder = WindowListDecoder::default();
        let mut result = None;
        for line in encode_windows(&windows).lines() {
            result = decoder.feed_line(line).or(result);
        }
        let result = result.unwrap();
        assert_eq!(result[0].title, "a b c");
        assert_eq!(result[0].state, WindowState::Focused);
        assert!(result[0].maximized);
        assert_eq!(result[1].state, WindowState::Minimized);
        assert!(!result[1].maximized);
        assert_eq!(result.len(), 2);
    }

    #[test]
    fn command_round_trip() {
        for cmd in [
            Command::Activate(3),
            Command::Toggle(4),
            Command::Minimize(6),
            Command::Maximize(8),
            Command::Close(5),
            Command::SetWallpaper(2),
            Command::SetFocusFollowsMouse(true),
            Command::SetVnc(false),
            Command::PopupAnchor(120),
            Command::PopupAnchor(-1),
        ] {
            assert_eq!(Command::parse(&cmd.encode()), Some(cmd));
        }
        assert_eq!(Command::parse("bogus 1"), None);
    }
}
