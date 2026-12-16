#![allow(irrefutable_let_patterns)]

#[cfg(target_os = "linux")]
mod grabs;
#[cfg(target_os = "linux")]
mod handlers;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod state;
#[cfg(target_os = "linux")]
mod winit;

#[cfg(target_os = "linux")]
pub use state::Rros;

#[cfg(target_os = "linux")]
pub struct CalloopData {
    state: Rros,
    display_handle: smithay::reexports::wayland_server::DisplayHandle,
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use smithay::reexports::{calloop::EventLoop, wayland_server::Display};

    if let Ok(env_filter) = tracing_subscriber::EnvFilter::try_from_default_env() {
        tracing_subscriber::fmt().with_env_filter(env_filter).init();
    } else {
        tracing_subscriber::fmt().init();
    }

    let mut event_loop: EventLoop<CalloopData> = EventLoop::try_new()?;

    let display: Display<Rros> = Display::new()?;
    let display_handle = display.handle();
    let state = Rros::new(&mut event_loop, display);

    let mut data = CalloopData {
        state,
        display_handle,
    };

    crate::winit::init_winit(&mut event_loop, &mut data)?;

    let socket_name = data.state.socket_name.clone();
    tracing::info!(
        "listening on WAYLAND_DISPLAY={}",
        socket_name.to_string_lossy()
    );

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        if let ("-c" | "--command", Some(command)) = (flag.as_str(), args.next()) {
            let spawned = std::process::Command::new("sh")
                .args(["-c", &command])
                .env("WAYLAND_DISPLAY", &socket_name)
                .spawn();
            if let Err(err) = spawned {
                tracing::warn!("failed to start {command:?}: {err}");
            }
        }
    }

    event_loop.run(None, &mut data, move |_| {})?;

    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("rros-compositor only runs on Linux; build it with tools/build.sh");
    std::process::exit(1);
}
