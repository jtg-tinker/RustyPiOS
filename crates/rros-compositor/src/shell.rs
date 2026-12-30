use std::io::Write;

use smithay::{
    desktop::Window,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{IsAlive, Logical, Point, Rectangle, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::xdg::{SurfaceCachedState, ToplevelSurface, XdgToplevelSurfaceData},
    },
};

use crate::Rros;

/// All rros-shell windows share this app ID; the title selects the role.
pub const SHELL_APP_ID: &str = "org.rros.Shell";
const DEFAULT_PANEL_HEIGHT: i32 = 48;
const MAX_FIXUPS: u8 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Panel,
    Launcher,
    Popup,
    App,
}

/// Stable identifier given to every toplevel, used by the shell IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowId(pub u64);

pub fn window_id(window: &Window) -> u64 {
    window.user_data().get::<WindowId>().map_or(0, |id| id.0)
}

/// Calls `f` with the toplevel's app ID and title, borrowed in place. `role`
/// runs per commit, per frame and per input event, so it must not allocate.
pub fn with_toplevel_info<T>(surface: &WlSurface, f: impl FnOnce(&str, &str) -> T) -> T {
    with_states(surface, |states| {
        match states.data_map.get::<XdgToplevelSurfaceData>() {
            Some(data) => {
                let data = data.lock().unwrap();
                f(
                    data.app_id.as_deref().unwrap_or_default(),
                    data.title.as_deref().unwrap_or_default(),
                )
            }
            None => f("", ""),
        }
    })
}

pub fn toplevel_info(surface: &WlSurface) -> (String, String) {
    with_toplevel_info(surface, |app_id, title| {
        (app_id.to_string(), title.to_string())
    })
}

pub fn role(window: &Window) -> Role {
    let Some(toplevel) = window.toplevel() else {
        return Role::App;
    };
    with_toplevel_info(toplevel.wl_surface(), |app_id, title| {
        if app_id != SHELL_APP_ID {
            return Role::App;
        }
        match title {
            "rros-panel" => Role::Panel,
            "rros-launcher" => Role::Launcher,
            "rros-popup" => Role::Popup,
            _ => Role::App,
        }
    })
}

pub fn is_panel(window: &Window) -> bool {
    role(window) == Role::Panel
}

impl Rros {
    fn output_geometry(&self) -> Option<Rectangle<i32, Logical>> {
        self.space.output_geometry(self.space.outputs().next()?)
    }

    fn find_role(&self, wanted: Role) -> Option<Window> {
        self.space
            .elements()
            .find(|window| role(window) == wanted)
            .cloned()
    }

    /// The part of the output not covered by the panel.
    pub fn usable_area(&self) -> Rectangle<i32, Logical> {
        let mut area = self.output_geometry().unwrap_or_default();
        if let Some(panel) = self.find_role(Role::Panel) {
            area.size.h = (area.size.h - panel.geometry().size.h).max(0);
        }
        area
    }

    pub fn next_window_location(&mut self) -> Point<i32, Logical> {
        let step = (self.windows_opened % 8) as i32;
        self.windows_opened += 1;
        self.usable_area().loc + Point::from((60 + 32 * step, 40 + 32 * step))
    }

    /// Keeps shell surfaces stacked above application windows.
    pub fn raise_panel(&mut self) {
        for wanted in [Role::Launcher, Role::Panel, Role::Popup] {
            if let Some(window) = self.find_role(wanted) {
                self.space.raise_element(&window, false);
            }
        }
    }

    /// Moves the shell popup to a new anchor (`None` = right edge).
    pub fn set_popup_anchor(&mut self, x: Option<i32>) {
        self.popup_anchor_x = x;
        if let Some(popup) = self.find_role(Role::Popup) {
            self.arrange_toplevel(&popup, false);
        }
    }

    /// Parks/unparks the shell popup (unmap without destroying its surface).
    pub fn park_popup(&mut self, parked: bool) {
        self.popup_parked = parked;
        if let Some(popup) = self.find_role(Role::Popup) {
            self.arrange_toplevel(&popup, false);
        }
    }

    /// A press that lands on an app surface or the bare desktop while the
    /// shell popup is open dismisses it — the popup never sees the press, so
    /// the shell is told over IPC (`D` line) to close it. Presses on shell
    /// surfaces (panel, launcher, the popup itself) are the shell's own
    /// business: the panel handles its empty areas itself.
    pub fn dismiss_popup_on_press(&mut self, pos: Point<f64, Logical>) {
        if self.popup_parked || self.find_role(Role::Popup).is_none() {
            return;
        }
        let hit = self.space.element_under(pos).map(|(w, _)| role(w));
        if matches!(hit, None | Some(Role::App)) {
            self.ipc_clients
                .retain_mut(|client| client.write_all(b"D\n").is_ok());
        }
    }

    /// Asks `toplevel` for `size`, re-sending the configure if the client drifts away from it.
    fn enforce_size(
        &mut self,
        window: &Window,
        size: smithay::utils::Size<i32, Logical>,
        first_commit: bool,
    ) {
        let toplevel = window.toplevel().unwrap();
        let changed = toplevel.with_pending_state(|state| {
            let changed = state.size != Some(size);
            state.size = Some(size);
            changed
        });
        if changed {
            self.size_fixups = 0;
            if !first_commit {
                toplevel.send_pending_configure();
            }
        } else if !first_commit && window.geometry().size != size && self.size_fixups < MAX_FIXUPS {
            // Slint resizes itself back to its preferred size shortly after mapping; ask again.
            self.size_fixups += 1;
            toplevel.send_configure();
        }
    }

    /// Called on every commit of a toplevel.
    pub fn arrange_toplevel(&mut self, window: &Window, first_commit: bool) {
        let Some(output) = self.output_geometry() else {
            return;
        };
        match role(window) {
            Role::App => {
                if first_commit {
                    self.focus_window(Some(window.clone()));
                }
            }
            Role::Panel => {
                let wanted_height =
                    with_states(window.toplevel().unwrap().wl_surface(), |states| {
                        states
                            .cached_state
                            .get::<SurfaceCachedState>()
                            .current()
                            .max_size
                            .h
                    });
                let height = if wanted_height > 0 {
                    wanted_height
                } else {
                    DEFAULT_PANEL_HEIGHT
                };
                self.enforce_size(window, (output.size.w, height).into(), first_commit);
                let location = output.loc
                    + Point::from((0, output.size.h - window.geometry().size.h.max(height)));
                if self.space.element_location(window) != Some(location) {
                    self.space.map_element(window.clone(), location, false);
                }
            }
            Role::Launcher => {
                let area = self.usable_area();
                self.enforce_size(window, area.size, first_commit);
                if first_commit || self.space.element_location(window) != Some(area.loc) {
                    self.space.map_element(window.clone(), area.loc, true);
                }
                if first_commit {
                    self.focus_window(Some(window.clone()));
                }
            }
            Role::Popup => {
                // Just above the panel: centred on the shell's anchor if it set one,
                // else at the right edge. Size comes from the client.
                // Parked = moved off-screen, NOT unmapped: the surface stays in
                // space.elements so its commits still reach arrange_toplevel.
                if self.popup_parked {
                    let loc = output.loc + Point::from((0, -(window.geometry().size.h + 200)));
                    if self.space.element_location(window) != Some(loc) {
                        self.space.map_element(window.clone(), loc, false);
                    }
                } else if window.geometry().size.w > 0 {
                    let panel_h = self
                        .find_role(Role::Panel)
                        .map(|p| p.geometry().size.h)
                        .unwrap_or(DEFAULT_PANEL_HEIGHT);
                    let width = window.geometry().size.w;
                    let x = match self.popup_anchor_x {
                        Some(centre) => (centre - width / 2).min(output.size.w - width - 4).max(4),
                        None => output.size.w - width - 8,
                    };
                    let loc = output.loc
                        + Point::from((x, output.size.h - panel_h - window.geometry().size.h - 4));
                    if self.space.element_location(window) != Some(loc) {
                        self.space.map_element(window.clone(), loc, false);
                    }
                    // map_element repositions but does not re-raise a mapped
                    // element: keep the popup above the launcher and apps.
                    self.space.raise_element(window, false);
                }
            }
        }
    }

    /// Gives keyboard focus to `window` (raising app windows), or to the topmost app window if `None`.
    pub fn focus_window(&mut self, window: Option<Window>) {
        let window = window.or_else(|| {
            self.space
                .elements()
                .rfind(|w| role(w) == Role::App && w.alive())
                .cloned()
        });
        if let Some(window) = &window
            && role(window) == Role::App
        {
            self.space.raise_element(window, true);
            self.raise_panel();
        }
        let surface = window
            .as_ref()
            .map(|w| w.toplevel().unwrap().wl_surface().clone());
        let serial = SERIAL_COUNTER.next_serial();
        self.seat
            .get_keyboard()
            .unwrap()
            .set_focus(self, surface, serial);
        for w in self.space.elements() {
            w.set_activated(Some(w) == window.as_ref());
            w.toplevel().unwrap().send_pending_configure();
        }
    }

    pub fn focused_window(&self) -> Option<Window> {
        let focus = self.seat.get_keyboard()?.current_focus()?;
        self.space
            .elements()
            .find(|w| w.toplevel().unwrap().wl_surface() == &focus)
            .cloned()
    }

    pub fn window_by_id(&self, id: u64) -> Option<Window> {
        self.space
            .elements()
            .chain(self.minimized.iter().map(|(w, _)| w))
            .find(|w| window_id(w) == id && role(w) == Role::App)
            .cloned()
    }

    pub fn minimize(&mut self, window: &Window) {
        let Some(location) = self.space.element_location(window) else {
            return;
        };
        self.space.unmap_elem(window);
        self.minimized.push((window.clone(), location));
        if self.focused_window().is_none() {
            self.focus_window(None);
        }
    }

    pub fn activate(&mut self, window: &Window) {
        if let Some(index) = self.minimized.iter().position(|(w, _)| w == window) {
            let (window, location) = self.minimized.remove(index);
            self.space.map_element(window, location, true);
        }
        self.focus_window(Some(window.clone()));
    }

    pub fn set_maximized(&mut self, surface: &ToplevelSurface, maximized: bool) {
        let Some(window) = self
            .space
            .elements()
            .find(|window| window.toplevel().unwrap() == surface)
            .cloned()
        else {
            return;
        };
        let area = self.usable_area();
        surface.with_pending_state(|state| {
            if maximized {
                state.states.set(xdg_toplevel::State::Maximized);
                state.size = Some(area.size);
            } else {
                state.states.unset(xdg_toplevel::State::Maximized);
                state.size = None;
            }
        });
        if maximized {
            self.space.map_element(window, area.loc, true);
            self.raise_panel();
        }
        if surface.is_initial_configure_sent() {
            surface.send_configure();
        }
    }
}
