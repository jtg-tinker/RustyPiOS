//! Connection to rros-compositor for the window list (taskbar).

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
    thread,
    time::Duration,
};

use rros_ipc::{Command, WindowInfo, WindowListDecoder, socket_path};

#[derive(Clone, Default)]
pub struct Compositor {
    writer: Arc<Mutex<Option<UnixStream>>>,
}

impl Compositor {
    /// Connects in the background (retrying) and calls `on_windows` with every
    /// window list update and `on_dismiss` on a `D` line (click outside the
    /// shell popup).
    pub fn connect(
        on_windows: impl Fn(Vec<WindowInfo>) + Send + 'static,
        on_dismiss: impl Fn() + Send + 'static,
    ) -> Self {
        let compositor = Self::default();
        let Ok(display) = std::env::var("WAYLAND_DISPLAY") else {
            return compositor;
        };
        let path = socket_path(&display);
        let writer = compositor.writer.clone();
        thread::spawn(move || {
            loop {
                if let Ok(stream) = UnixStream::connect(&path) {
                    *writer.lock().unwrap() = stream.try_clone().ok();
                    let mut decoder = WindowListDecoder::default();
                    for line in BufReader::new(stream).lines() {
                        let Ok(line) = line else { break };
                        if line == "D" {
                            on_dismiss();
                            continue;
                        }
                        if let Some(windows) = decoder.feed_line(&line) {
                            on_windows(windows);
                        }
                    }
                    *writer.lock().unwrap() = None;
                    on_windows(Vec::new());
                }
                thread::sleep(Duration::from_secs(1));
            }
        });
        compositor
    }

    pub fn send(&self, command: Command) {
        if let Some(stream) = self.writer.lock().unwrap().as_mut() {
            let _ = stream.write_all(command.encode().as_bytes());
        }
    }
}
