use std::{ffi::OsString, path::PathBuf, sync::Arc};

use smithay::{
    backend::renderer::element::memory::MemoryRenderBuffer,
    desktop::{PopupManager, Space, Window, WindowSurfaceType},
    input::{Seat, SeatState},
    reexports::{
        calloop::{
            EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, generic::Generic,
        },
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        output::OutputManagerState,
        selection::data_device::DataDeviceState,
        shell::xdg::XdgShellState,
        shm::ShmState,
        socket::ListeningSocketSource,
    },
};

use crate::CalloopData;

/// Persisted user settings shared with rros-shell via ~/.config/rros/settings.conf.
pub struct ShellSettings {
    pub wallpaper: u8,
    pub focus_follows_mouse: bool,
    pub vnc_enabled: bool,
}

impl Default for ShellSettings {
    fn default() -> Self {
        Self {
            wallpaper: 0,
            focus_follows_mouse: false,
            vnc_enabled: true,
        }
    }
}

impl ShellSettings {
    fn load() -> Self {
        let mut settings = Self::default();
        let Some(path) = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|dir| dir.join("rros/settings.conf"))
        else {
            return settings;
        };
        let Ok(contents) = std::fs::read_to_string(path) else {
            return settings;
        };
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            match (key.trim(), value.trim()) {
                ("wallpaper", v) => {
                    settings.wallpaper = v.parse().unwrap_or(0);
                }
                ("focus_follows_mouse", "1" | "true") => settings.focus_follows_mouse = true,
                ("vnc", "0" | "false" | "off") => settings.vnc_enabled = false,
                _ => {}
            }
        }
        settings
    }
}

pub struct Rros {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    pub space: Space<Window>,
    pub loop_signal: LoopSignal,
    pub loop_handle: LoopHandle<'static, CalloopData>,
    pub kms: Option<crate::kms::Kms>,
    pub wallpaper: MemoryRenderBuffer,
    pub logo: Option<(MemoryRenderBuffer, i32, i32)>,
    pub cursors: [MemoryRenderBuffer; 6],
    pub cursor_status: smithay::input::pointer::CursorImageStatus,
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    pub windows_opened: u32,
    pub size_fixups: u8,
    pub next_window_id: u64,
    pub minimized: Vec<(Window, Point<i32, Logical>)>,
    pub ipc_clients: Vec<std::os::unix::net::UnixStream>,
    pub last_snapshot: String,
    pub last_window_hash: u64,
    pub popup_anchor_x: Option<i32>,
    /// Parked = unmapped but kept alive so the shell's popup re-opens instantly
    /// (window show/hide recreates the Wayland surface, a ~2 s round trip).
    pub popup_parked: bool,
    pub wallpaper_id: u8,
    pub focus_follows_mouse: bool,
    pub vnc_enabled: bool,
    pub vnc: Option<Arc<crate::vnc::Shared>>,
    pub vnc_button_mask: u8,

    // Smithay State
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Rros>,
    pub data_device_state: DataDeviceState,
    pub popups: PopupManager,

    pub seat: Seat<Self>,
}

impl Rros {
    pub fn new(event_loop: &mut EventLoop<'static, CalloopData>, display: Display<Self>) -> Self {
        let start_time = std::time::Instant::now();

        let settings = ShellSettings::load();

        let dh = display.handle();

        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);
        let mut seat_state = SeatState::new();
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let popups = PopupManager::default();

        // A seat is a group of keyboards, pointer and touch devices.
        // A seat typically has a pointer and maintains a keyboard focus and a pointer focus.
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "seat0");

        // Notify clients that we have a keyboard, for the sake of the example we assume that keyboard is always present.
        // You may want to track keyboard hot-plug in real compositor.
        seat.add_keyboard(Default::default(), 200, 25).unwrap();

        // Notify clients that we have a pointer (mouse)
        // Here we assume that there is always pointer plugged in
        seat.add_pointer();
        seat.add_touch();

        // A space represents a two-dimensional plane. Windows and Outputs can be mapped onto it.
        //
        // Windows get a position and stacking order through mapping.
        // Outputs become views of a part of the Space and can be rendered via Space::render_output.
        let space = Space::default();

        let socket_name = Self::init_wayland_listener(display, event_loop);
        let cursor_shape_state =
            smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Rros>(&dh);

        // Get the loop signal, used to stop the event loop
        let loop_signal = event_loop.get_signal();

        Self {
            start_time,
            display_handle: dh,

            space,
            loop_signal,
            loop_handle: event_loop.handle(),
            kms: None,
            wallpaper: crate::render::wallpaper_buffer(settings.wallpaper),
            logo: crate::render::logo_buffer(),
            cursors: crate::render::cursor_buffers(),
            cursor_status: smithay::input::pointer::CursorImageStatus::default_named(),
            cursor_shape_state,
            windows_opened: 0,
            size_fixups: 0,
            next_window_id: 1,
            minimized: Vec::new(),
            ipc_clients: Vec::new(),
            last_snapshot: rros_ipc::encode_windows(&[]),
            last_window_hash: 0,
            popup_anchor_x: None,
            popup_parked: false,
            wallpaper_id: settings.wallpaper,
            focus_follows_mouse: settings.focus_follows_mouse,
            vnc_enabled: settings.vnc_enabled,
            vnc: None,
            vnc_button_mask: 0,
            socket_name,

            compositor_state,
            xdg_shell_state,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            popups,
            seat,
        }
    }

    fn init_wayland_listener(
        display: Display<Rros>,
        event_loop: &mut EventLoop<'static, CalloopData>,
    ) -> OsString {
        // Creates a new listening socket, automatically choosing the next available `wayland` socket name.
        let listening_socket = ListeningSocketSource::new_auto().unwrap();

        // Get the name of the listening socket.
        // Clients will connect to this socket.
        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                // Inside the callback, you should insert the client into the display.
                //
                // You may also associate some data with the client when inserting the client.
                state
                    .display_handle
                    .insert_client(client_stream, Arc::new(ClientState::default()))
                    .unwrap();
            })
            .expect("Failed to init the wayland event source.");

        // You also need to add the display itself to the event loop, so that client events will be processed by wayland-server.
        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // Safety: we don't drop the display
                    unsafe {
                        display
                            .get_mut()
                            .dispatch_clients(&mut state.state)
                            .unwrap();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }

    pub fn surface_under(
        &self,
        pos: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.space
            .element_under(pos)
            .and_then(|(window, location)| {
                window
                    .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                    .map(|(s, p)| (s, (p + location).to_f64()))
            })
    }
}

#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}
