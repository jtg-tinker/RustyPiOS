use smithay::{
    desktop::Window,
    reexports::{
        wayland_protocols::xdg::shell::server::xdg_toplevel,
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::{Logical, Point, Rectangle, SERIAL_COUNTER},
    wayland::{
        compositor::with_states,
        shell::xdg::{SurfaceCachedState, ToplevelSurface, XdgToplevelSurfaceData},
    },
};

use crate::Rros;

pub const PANEL_APP_ID: &str = "org.rros.Panel";
const DEFAULT_PANEL_HEIGHT: i32 = 48;
const MAX_PANEL_FIXUPS: u8 = 8;

fn app_id(surface: &WlSurface) -> Option<String> {
    with_states(surface, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().unwrap().app_id.clone())
    })
}

pub fn is_panel(window: &Window) -> bool {
    window
        .toplevel()
        .is_some_and(|toplevel| app_id(toplevel.wl_surface()).as_deref() == Some(PANEL_APP_ID))
}

impl Rros {
    fn output_geometry(&self) -> Option<Rectangle<i32, Logical>> {
        self.space.output_geometry(self.space.outputs().next()?)
    }

    fn panel(&self) -> Option<Window> {
        self.space
            .elements()
            .find(|window| is_panel(window))
            .cloned()
    }

    /// The part of the output not covered by the panel.
    pub fn usable_area(&self) -> Rectangle<i32, Logical> {
        let mut area = self.output_geometry().unwrap_or_default();
        if let Some(panel) = self.panel() {
            area.size.h = (area.size.h - panel.geometry().size.h).max(0);
        }
        area
    }

    pub fn next_window_location(&mut self) -> Point<i32, Logical> {
        let step = (self.windows_opened % 8) as i32;
        self.windows_opened += 1;
        self.usable_area().loc + Point::from((60 + 32 * step, 40 + 32 * step))
    }

    pub fn raise_panel(&mut self) {
        if let Some(panel) = self.panel() {
            self.space.raise_element(&panel, false);
        }
    }

    /// Called on every commit of a toplevel: keeps the panel stretched along the bottom edge
    /// and gives new application windows focus.
    pub fn arrange_toplevel(&mut self, window: &Window, first_commit: bool) {
        let toplevel = window.toplevel().unwrap();
        if !is_panel(window) {
            if first_commit {
                let serial = SERIAL_COUNTER.next_serial();
                let surface = toplevel.wl_surface().clone();
                self.seat
                    .get_keyboard()
                    .unwrap()
                    .set_focus(self, Some(surface), serial);
            }
            return;
        }
        let Some(output) = self.output_geometry() else {
            return;
        };

        let wanted_height = with_states(toplevel.wl_surface(), |states| {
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
        let size = (output.size.w, height).into();
        let changed = toplevel.with_pending_state(|state| {
            let changed = state.size != Some(size);
            state.size = Some(size);
            changed
        });
        if changed {
            self.panel_fixups = 0;
            if !first_commit {
                toplevel.send_pending_configure();
            }
        } else if !first_commit
            && window.geometry().size != size
            && self.panel_fixups < MAX_PANEL_FIXUPS
        {
            // The client resized itself away from the configured size; ask again.
            self.panel_fixups += 1;
            toplevel.send_configure();
        }

        let location =
            output.loc + Point::from((0, output.size.h - window.geometry().size.h.max(height)));
        if self.space.element_location(window) != Some(location) {
            self.space.map_element(window.clone(), location, false);
        }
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
