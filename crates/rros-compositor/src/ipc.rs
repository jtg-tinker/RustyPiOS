use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
};

use rros_ipc::{Command, WindowInfo, WindowState, encode_windows, socket_path};
use smithay::{
    reexports::calloop::{EventLoop, Interest, Mode, PostAction, generic::Generic},
    utils::IsAlive,
};

use crate::{
    CalloopData, Rros,
    shell::{Role, role, toplevel_info, window_id},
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
            Command::Activate(_) | Command::Toggle(_) | Command::Close(_) => {
                let id = match command {
                    Command::Activate(id) | Command::Toggle(id) | Command::Close(id) => id,
                    _ => unreachable!(),
                };
                let Some(window) = self.window_by_id(id) else {
                    return;
                };
                match command {
                    Command::Activate(_) => self.activate(&window),
                    Command::Toggle(_) if self.focused_window().as_ref() == Some(&window) => {
                        self.minimize(&window)
                    }
                    Command::Toggle(_) => self.activate(&window),
                    Command::Close(_) => window.toplevel().unwrap().send_close(),
                    _ => unreachable!(),
                }
            }
        }
    }

    /// Sends the window list to shell clients if it changed since the last call.
    pub fn publish_windows(&mut self) {
        self.minimized.retain(|(w, _)| w.alive());
        let focused = self.focused_window();
        let mut windows: Vec<WindowInfo> = Vec::new();
        let mapped = self.space.elements().map(|w| (w, false));
        let minimized = self.minimized.iter().map(|(w, _)| (w, true));
        for (window, is_minimized) in mapped.chain(minimized) {
            if role(window) != Role::App || !window.alive() {
                continue;
            }
            let (app_id, title) = toplevel_info(window.toplevel().unwrap().wl_surface());
            let state = if is_minimized {
                WindowState::Minimized
            } else if focused.as_ref() == Some(window) {
                WindowState::Focused
            } else {
                WindowState::Normal
            };
            windows.push(WindowInfo {
                id: window_id(window),
                state,
                app_id,
                title,
            });
        }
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
