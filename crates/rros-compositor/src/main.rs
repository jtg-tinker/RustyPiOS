#![allow(irrefutable_let_patterns)]

#[cfg(target_os = "linux")]
mod grabs;
#[cfg(target_os = "linux")]
mod handlers;
#[cfg(target_os = "linux")]
mod input;
#[cfg(target_os = "linux")]
mod ipc;
#[cfg(target_os = "linux")]
mod kms;
#[cfg(target_os = "linux")]
mod render;
#[cfg(target_os = "linux")]
mod shell;
#[cfg(target_os = "linux")]
mod state;
#[cfg(target_os = "linux")]
mod vnc;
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

    let mut event_loop: EventLoop<'static, CalloopData> = EventLoop::try_new()?;

    let display: Display<Rros> = Display::new()?;
    let display_handle = display.handle();
    let state = Rros::new(&mut event_loop, display);

    let mut data = CalloopData {
        state,
        display_handle,
    };

    let args: Vec<String> = std::env::args().skip(1).collect();
    let nested = match args
        .iter()
        .find(|arg| matches!(arg.as_str(), "--nested" | "--kms"))
    {
        Some(flag) => flag == "--nested",
        None => {
            std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some()
        }
    };
    if nested {
        crate::winit::init_winit(&mut event_loop, &mut data)?;
    } else {
        crate::kms::init_kms(&mut event_loop, &mut data)?;
    }

    // Optional VNC screen share: --vnc[=PORT] or RROS_VNC[=PORT].
    let vnc_port = args
        .iter()
        .find_map(|arg| {
            if arg == "--vnc" {
                Some(String::new())
            } else {
                arg.strip_prefix("--vnc=").map(String::from)
            }
        })
        .or_else(|| {
            std::env::var("RROS_VNC")
                .ok()
                .filter(|v| !v.is_empty() && v != "0")
        });
    if let Some(value) = vnc_port {
        let port = match value.as_str() {
            "" | "1" | "true" => crate::vnc::DEFAULT_PORT,
            other => other.parse().unwrap_or(crate::vnc::DEFAULT_PORT),
        };
        match crate::vnc::start(port) {
            Ok((shared, rx)) => {
                shared.set_enabled(data.state.vnc_enabled);
                data.state.vnc = Some(shared);
                use smithay::reexports::calloop::channel::Event as ChannelEvent;
                if event_loop
                    .handle()
                    .insert_source(rx, |event, _, data| {
                        if let ChannelEvent::Msg(ev) = event {
                            data.state.vnc_input(ev);
                        }
                    })
                    .is_err()
                {
                    tracing::warn!("vnc: failed to register input source");
                }
            }
            Err(err) => tracing::warn!("vnc: disabled ({err})"),
        }
    }

    let socket_name = data.state.socket_name.clone();
    tracing::info!(
        "listening on WAYLAND_DISPLAY={}",
        socket_name.to_string_lossy()
    );

    if let Err(err) = crate::ipc::init_ipc(&mut event_loop, &socket_name.to_string_lossy()) {
        tracing::warn!("shell ipc unavailable: {err}");
    }

    let mut args = args.into_iter();
    while let Some(flag) = args.next() {
        if matches!(flag.as_str(), "-c" | "--command")
            && let Some(command) = args.next()
        {
            let spawned = std::process::Command::new("sh")
                .args(["-c", &command])
                .env("WAYLAND_DISPLAY", &socket_name)
                .env("XDG_SESSION_TYPE", "wayland")
                .env("GDK_BACKEND", "wayland")
                .env("QT_QPA_PLATFORM", "wayland")
                .env("MOZ_ENABLE_WAYLAND", "1")
                .env("ELECTRON_OZONE_PLATFORM_HINT", "wayland")
                .spawn();
            if let Err(err) = spawned {
                tracing::warn!("failed to start {command:?}: {err}");
            }
        }
    }

    event_loop.run(None, &mut data, move |data| {
        data.state.publish_windows();
        let _ = data.display_handle.flush_clients();
        // Client commits only wake the loop; nothing else renders them until
        // the next vblank/idle tick, so a shell popup could sit unseen for
        // seconds. render_kms is a no-op when a frame is pending or there's
        // no damage.
        data.state.render_kms();
    })?;

    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("rros-compositor only runs on Linux; build it with tools/build.sh");
    std::process::exit(1);
}
