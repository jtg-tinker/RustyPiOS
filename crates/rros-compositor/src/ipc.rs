use std::{
    hash::{DefaultHasher, Hash, Hasher},
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
};

use rros_ipc::{Command, WindowInfo, WindowState, encode_windows, socket_path};
use smithay::{
    reexports::{
        calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic},
        wayland_protocols::xdg::shell::server::xdg_toplevel,
    },
    utils::IsAlive,
};

use crate::{
    CalloopData, Rros,
    shell::{Role, role, toplevel_info, window_id, with_toplevel_info},
};

pub fn init_ipc(
    event_loop: &mut EventLoop<'static, CalloopData>,
    wayland_display: &str,
) -> std::io::Result<()> {
    let path = socket_path(wayland_display);
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    listener.set_nonblocking(true)?;
    tracing::info!("shell ipc on {}", path.display());

    let handle = event_loop.handle();
    event_loop
        .handle()
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            move |_, listener, data| {
                while let Ok((stream, _)) = listener.accept() {
                    if let Err(err) = add_client(&handle, stream, &mut data.state) {
                        tracing::warn!("ipc client setup failed: {err}");
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(())
}

fn add_client(
    handle: &smithay::reexports::calloop::LoopHandle<'static, CalloopData>,
    stream: UnixStream,
    state: &mut Rros,
) -> std::io::Result<()> {
    stream.set_nonblocking(true)?;
    let mut writer = stream.try_clone()?;
    if writer.write_all(state.last_snapshot.as_bytes()).is_ok() {
        state.ipc_clients.push(writer);
    }
    let mut buffer = String::new();
    handle
        .insert_source(
            Generic::new(stream, Interest::READ, Mode::Level),
            move |_, stream, data| {
                let mut chunk = [0u8; 512];
                loop {
                    // Safety: the stream is not dropped while the source is registered.
                    match unsafe { stream.get_mut() }.read(&mut chunk) {
                        Ok(0) => return Ok(PostAction::Remove),
                        Ok(n) => buffer.push_str(&String::from_utf8_lossy(&chunk[..n])),
                        Err(err) if err.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => return Ok(PostAction::Remove),
                    }
                }
                while let Some(end) = buffer.find('\n') {
                    let line: String = buffer.drain(..=end).collect();
                    if let Some(command) = Command::parse(&line) {
                        data.state.handle_command(command);
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    Ok(())
}

impl Rros {
    fn handle_command(&mut self, command: Command) {
        match command {
            Command::SetWallpaper(id) => {
                self.wallpaper_id = id;
                self.wallpaper = crate::render::wallpaper_buffer(id);
            }
            Command::SetFocusFollowsMouse(on) => self.focus_follows_mouse = on,
            Command::SetVnc(on) => {
                self.vnc_enabled = on;
                if let Some(vnc) = &self.vnc {
                    vnc.set_enabled(on);
                }
            }
            Command::PopupAnchor(x) => {
                if x <= -2 {
                    self.park_popup(true);
                } else {
                    self.park_popup(false);
                    self.set_popup_anchor((x >= 0).then_some(x));
                }
            }
            Command::Activate(id)
            | Command::Toggle(id)
            | Command::Minimize(id)
            | Command::Maximize(id)
            | Command::Close(id) => {
                let Some(window) = self.window_by_id(id) else {
                    return;
                };
                match command {
                    Command::Activate(_) => self.activate(&window),
                    Command::Toggle(_) if self.focused_window().as_ref() == Some(&window) => {
                        self.minimize(&window)
                    }
                    Command::Toggle(_) => self.activate(&window),
                    Command::Minimize(_) => self.minimize(&window),
                    Command::Maximize(_) => {
                        if self.minimized.iter().any(|(w, _)| w == &window) {
                            self.activate(&window);
                        }
                        let toplevel = window.toplevel().unwrap();
                        let maximized = toplevel
                            .current_state()
                            .states
                            .contains(xdg_toplevel::State::Maximized);
                        self.set_maximized(toplevel, !maximized);
                    }
                    Command::Close(_) => window.toplevel().unwrap().send_close(),
                    _ => unreachable!(),
                }
            }
        }
    }

    /// Sends the window list to shell clients if it changed since the last call.
    ///
    /// Runs after every event-loop dispatch, so the unchanged case only hashes
    /// the windows in place; the list and snapshot are built on a change.
    pub fn publish_windows(&mut self) {
        self.minimized.retain(|(w, _)| w.alive());
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        let app_windows = || {
            let mapped = self.space.elements().map(|w| (w, false));
            let minimized = self.minimized.iter().map(|(w, _)| (w, true));
            mapped
                .chain(minimized)
                .filter(|(w, _)| role(w) == Role::App && w.alive())
                .map(|(window, is_minimized)| {
                    let toplevel = window.toplevel().unwrap();
                    let surface = toplevel.wl_surface();
                    let state = if is_minimized {
                        WindowState::Minimized
                    } else if focus.as_ref() == Some(surface) {
                        WindowState::Focused
                    } else {
                        WindowState::Normal
                    };
                    let maximized = toplevel
                        .current_state()
                        .states
                        .contains(xdg_toplevel::State::Maximized);
                    (window, surface, state, maximized)
                })
        };

        // Summed per-window hashes: independent of stacking order.
        let mut hash = 0u64;
        for (window, surface, state, maximized) in app_windows() {
            let mut hasher = DefaultHasher::new();
            window_id(window).hash(&mut hasher);
            (state as u8).hash(&mut hasher);
            maximized.hash(&mut hasher);
            with_toplevel_info(surface, |app_id, title| {
                app_id.hash(&mut hasher);
                title.hash(&mut hasher);
            });
            hash = hash.wrapping_add(hasher.finish());
        }
        if hash == self.last_window_hash {
            return;
        }
        self.last_window_hash = hash;

        let mut windows: Vec<WindowInfo> = app_windows()
            .map(|(window, surface, state, maximized)| {
                let (app_id, title) = toplevel_info(surface);
                WindowInfo {
                    id: window_id(window),
                    state,
                    maximized,
                    app_id,
                    title,
                }
            })
            .collect();
        windows.sort_by_key(|w| w.id);
        let snapshot = encode_windows(&windows);
        if snapshot == self.last_snapshot {
            return;
        }
        self.ipc_clients
            .retain_mut(|client| client.write_all(snapshot.as_bytes()).is_ok());
        self.last_snapshot = snapshot;
    }
}
