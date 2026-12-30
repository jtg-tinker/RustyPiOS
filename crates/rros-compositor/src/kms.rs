use std::{
    error::Error,
    time::{Duration, Instant},
};

use smithay::{
    backend::{
        allocator::{
            Fourcc, Modifier,
            dmabuf::Dmabuf,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{DrmDevice, DrmDeviceFd, DrmEvent, DrmNode, GbmBufferedSurface},
        egl::{EGLContext, EGLDisplay},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            Bind, Frame, ImportDma, Renderer,
            damage::OutputDamageTracker,
            element::{Element, RenderElement},
            gles::{GlesRenderer, ffi},
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{all_gpus, primary_gpu},
    },
    delegate_dmabuf,
    output::{Mode as WlMode, Output, PhysicalProperties},
    reexports::{
        calloop::{
            EventLoop,
            timer::{TimeoutAction, Timer},
        },
        drm::control::{Device as ControlDevice, Mode, ModeTypeFlags, connector, crtc},
        input::Libinput,
        rustix::fs::OFlags,
    },
    utils::{DeviceFd, Point, Rectangle, Scale, Transform},
    wayland::dmabuf::{
        DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
    },
};

use crate::{
    CalloopData, Rros,
    render::{CLEAR_COLOR, output_elements},
};

const IDLE_RECHECK: Duration = Duration::from_millis(16);
const IDLE_IDLE: Duration = Duration::from_millis(250);
const VNC_MIN_INTERVAL: Duration = Duration::from_millis(300);

/// `render_kms`'s result: whether a frame was queued, plus the VNC pixel copy.
type RenderOutcome = Result<(bool, Option<(u32, u32, Vec<u8>)>), Box<dyn Error>>;

pub struct Kms {
    pub session: LibSeatSession,
    drm: DrmDevice,
    renderer: GlesRenderer,
    surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
    output: Output,
    damage_tracker: OutputDamageTracker,
    dmabuf_state: DmabufState,
    _dmabuf_global: DmabufGlobal,
    active: bool,
    frame_pending: bool,
    timer_armed: bool,
    vnc_last_capture: Instant,
    vnc_seen_clients: usize,
    /// A rendered frame skipped VNC capture (throttle); clients hold a stale
    /// frame until the next damage — force a capture once the throttle clears.
    pub(crate) vnc_dirty: bool,
    pub(crate) last_damage: Instant,
}

pub fn init_kms(
    event_loop: &mut EventLoop<'static, CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn Error>> {
    let (mut session, session_notifier) = LibSeatSession::new()?;
    let seat_name = session.seat();

    let mut gpus = all_gpus(&seat_name)?;
    if let Some(primary) = primary_gpu(&seat_name)? {
        gpus.retain(|path| *path != primary);
        gpus.insert(0, primary);
    }

    let mut found = None;
    for path in gpus {
        let flags = OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK;
        let fd = match session.open(&path, flags) {
            Ok(fd) => DrmDeviceFd::new(DeviceFd::from(fd)),
            Err(err) => {
                tracing::warn!("cannot open {}: {err}", path.display());
                continue;
            }
        };
        let (drm, drm_notifier) = match DrmDevice::new(fd.clone(), true) {
            Ok(device) => device,
            Err(err) => {
                tracing::warn!("cannot use {}: {err}", path.display());
                continue;
            }
        };
        if let Some(pick) = pick_connector(&drm) {
            tracing::info!("using {} for display", path.display());
            found = Some((path, fd, drm, drm_notifier, pick));
            break;
        }
    }
    let (path, fd, mut drm, drm_notifier, (connector, crtc, mode)) =
        found.ok_or("no display connected to any graphics device")?;

    let gbm = GbmDevice::new(fd)?;
    let egl_display = unsafe { EGLDisplay::new(gbm.clone())? };
    let renderer = unsafe { GlesRenderer::new(EGLContext::new(&egl_display)?)? };
    let linear_only = std::env::var_os("RROS_LINEAR_SCANOUT").is_some();
    let render_formats = renderer
        .egl_context()
        .dmabuf_render_formats()
        .iter()
        .copied()
        .filter(|format| !linear_only || format.modifier == Modifier::Linear)
        .collect::<Vec<_>>();

    let drm_surface = drm.create_surface(crtc, mode, &[connector.handle()])?;
    let allocator = GbmAllocator::new(gbm, GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
    let surface = GbmBufferedSurface::new(
        drm_surface,
        allocator,
        &[
            Fourcc::Argb8888,
            Fourcc::Xrgb8888,
            Fourcc::Abgr8888,
            Fourcc::Xbgr8888,
        ],
        render_formats,
    )?;

    let name = format!(
        "{}-{}",
        connector.interface().as_str(),
        connector.interface_id()
    );
    let (width_mm, height_mm) = connector.size().unwrap_or((0, 0));
    let output = Output::new(
        name.clone(),
        PhysicalProperties {
            size: (width_mm as i32, height_mm as i32).into(),
            subpixel: connector.subpixel().into(),
            make: "Unknown".into(),
            model: "Unknown".into(),
        },
    );
    let _global = output.create_global::<Rros>(&data.display_handle);
    let wl_mode = WlMode::from(mode);
    output.set_preferred(wl_mode);
    output.change_current_state(
        Some(wl_mode),
        Some(Transform::Normal),
        None,
        Some((0, 0).into()),
    );
    data.state.space.map_output(&output, (0, 0));
    tracing::info!("output {name}: {}x{}", wl_mode.size.w, wl_mode.size.h);

    let mut dmabuf_state = DmabufState::new();
    let feedback = DmabufFeedbackBuilder::new(
        DrmNode::from_path(&path)?.dev_id(),
        renderer.dmabuf_formats(),
    )
    .build()?;
    let dmabuf_global =
        dmabuf_state.create_global_with_default_feedback::<Rros>(&data.display_handle, &feedback);

    data.state.kms = Some(Kms {
        session: session.clone(),
        drm,
        renderer,
        surface,
        damage_tracker: OutputDamageTracker::from_output(&output),
        output,
        dmabuf_state,
        _dmabuf_global: dmabuf_global,
        active: true,
        frame_pending: false,
        timer_armed: false,
        vnc_last_capture: Instant::now(),
        vnc_seen_clients: 0,
        vnc_dirty: false,
        last_damage: Instant::now(),
    });

    let mut libinput =
        Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.into());
    libinput
        .udev_assign_seat(&seat_name)
        .map_err(|()| "failed to assign the seat to libinput")?;

    let handle = event_loop.handle();
    handle.insert_source(
        LibinputInputBackend::new(libinput.clone()),
        |event, _, data| {
            data.state.process_input_event(event);
        },
    )?;

    handle.insert_source(drm_notifier, |event, _, data| match event {
        DrmEvent::VBlank(_) => {
            if let Some(kms) = data.state.kms.as_mut() {
                if let Err(err) = kms.surface.frame_submitted() {
                    tracing::warn!("frame_submitted failed: {err}");
                }
                kms.frame_pending = false;
            }
            data.state.send_frames();
            data.state.render_kms();
        }
        DrmEvent::Error(err) => tracing::error!("drm error: {err}"),
    })?;

    handle.insert_source(session_notifier, move |event, _, data| {
        let Some(kms) = data.state.kms.as_mut() else {
            return;
        };
        match event {
            SessionEvent::PauseSession => {
                libinput.suspend();
                kms.drm.pause();
                kms.active = false;
            }
            SessionEvent::ActivateSession => {
                if libinput.resume().is_err() {
                    tracing::warn!("failed to resume libinput");
                }
                if let Err(err) = kms.drm.activate(false) {
                    tracing::warn!("failed to reactivate drm device: {err}");
                }
                kms.surface.reset_buffers();
                kms.active = true;
                kms.frame_pending = false;
                data.state.render_kms();
            }
        }
    })?;

    data.state.render_kms();
    Ok(())
}

fn pick_connector(drm: &DrmDevice) -> Option<(connector::Info, crtc::Handle, Mode)> {
    let resources = drm.resource_handles().ok()?;
    resources
        .connectors()
        .iter()
        .filter_map(|handle| drm.get_connector(*handle, true).ok())
        .filter(|info| info.state() == connector::State::Connected)
        .find_map(|info| {
            let mode = *info
                .modes()
                .iter()
                .find(|mode| mode.mode_type().contains(ModeTypeFlags::PREFERRED))
                .or_else(|| info.modes().first())?;
            let crtc = info
                .encoders()
                .iter()
                .filter_map(|encoder| drm.get_encoder(*encoder).ok())
                .flat_map(|encoder| resources.filter_crtcs(encoder.possible_crtcs()))
                .next()?;
            Some((info, crtc, mode))
        })
}

impl Rros {
    pub fn render_kms(&mut self) {
        let Some(kms) = self.kms.as_mut() else {
            return;
        };
        if !kms.active || kms.frame_pending {
            return;
        }

        let pointer_location = self.seat.get_pointer().unwrap().current_location();
        let cursor =
            crate::render::resolve_cursor_kind(&self.space, pointer_location, &self.cursor_status)
                .map(|kind| {
                    let (hot_x, hot_y) = crate::render::CURSOR_HOTSPOTS[kind.index()];
                    (
                        &self.cursors[kind.index()],
                        pointer_location - Point::from((hot_x as f64, hot_y as f64)),
                    )
                });
        let queued = (|| -> RenderOutcome {
            let (mut dmabuf, age) = kms.surface.next_buffer()?;
            let elements = output_elements(
                &mut kms.renderer,
                &self.space,
                &kms.output,
                &self.wallpaper,
                self.logo.as_ref().map(|(b, w, h)| (b, *w, *h)),
                cursor,
            )?;
            // The damage tracker only decides WHETHER the frame changed; every
            // element is then drawn in full. Scissored rendering left stale
            // pixels in vacated regions on the physical display.
            let has_damage = kms
                .damage_tracker
                .damage_output(age as usize, &elements)
                .map(|(damage, _)| damage.is_some())?;
            let vnc_on = self.vnc.as_ref().is_some_and(|v| v.enabled());
            let vnc_clients = self.vnc.as_ref().map(|v| v.client_count()).unwrap_or(0);
            let new_client = vnc_clients > kms.vnc_seen_clients;
            kms.vnc_seen_clients = vnc_clients;
            if !has_damage {
                // Nothing queued, but the buffer still holds the last frame —
                // publish it so idle desktops stay visible over VNC.
                // If a rendered frame skipped capture under the throttle — or a
                // client just connected — draw once more so clients converge on
                // a fresh frame instead of staying stale until the next damage.
                if !(vnc_on
                    && vnc_clients > 0
                    && (kms.vnc_dirty || new_client)
                    && kms.vnc_last_capture.elapsed() >= VNC_MIN_INTERVAL)
                {
                    return Ok((false, None));
                }
            }
            let output_size = kms
                .output
                .current_mode()
                .map(|m| m.size)
                .unwrap_or_default();
            let output_scale = Scale::from(kms.output.current_scale().fractional_scale());
            let mut framebuffer = kms.renderer.bind(&mut dmabuf)?;
            let mut frame =
                kms.renderer
                    .render(&mut framebuffer, output_size, Transform::Normal)?;
            frame.clear(CLEAR_COLOR.into(), &[Rectangle::from_size(output_size)])?;
            for element in elements.iter().rev() {
                let geo = element.geometry(output_scale);
                let whole = [Rectangle::from_size(geo.size)];
                element.draw(&mut frame, element.src(), geo, &whole, &[])?;
            }
            let sync = frame.finish()?;
            // Only pay for glReadPixels when a client is connected and this
            // buffer will be queued — an unqueued spare buffer does not
            // necessarily hold the displayed image, so capturing it can
            // publish garbage.
            let vnc_copy = if vnc_on
                && vnc_clients > 0
                && (new_client || kms.vnc_last_capture.elapsed() >= VNC_MIN_INTERVAL)
            {
                kms.vnc_last_capture = Instant::now();
                let size = output_size;
                // GLES2 has no PBO support, so renderer.copy_framebuffer can't be
                // used; read the still-bound target FBO directly instead.
                let mut pixels = vec![0u8; (size.w.max(0) * size.h.max(0) * 4) as usize];
                match kms.renderer.with_context(|gl| unsafe {
                    gl.ReadPixels(
                        0,
                        0,
                        size.w,
                        size.h,
                        ffi::RGBA,
                        ffi::UNSIGNED_BYTE,
                        pixels.as_mut_ptr().cast(),
                    );
                    gl.GetError()
                }) {
                    Ok(ffi::NO_ERROR) => Some((size.w as u32, size.h as u32, pixels)),
                    Ok(err) => {
                        tracing::warn!("vnc: glReadPixels failed: {err:#x}");
                        None
                    }
                    Err(err) => {
                        tracing::warn!("vnc: gl context error: {err}");
                        None
                    }
                }
            } else {
                None
            };
            // vc4 honors FB_DAMAGE_CLIPS but its partial scanout leaves stale
            // pixels on screen during window moves; send no clips so every
            // flip updates the whole framebuffer.
            kms.surface.queue_buffer(Some(sync), None, ())?;
            // A frame that rendered but wasn't captured leaves VNC stale.
            if vnc_on && vnc_clients > 0 {
                kms.vnc_dirty = vnc_copy.is_none();
            }
            Ok((true, vnc_copy))
        })();

        match queued {
            Ok((queued, vnc_copy)) => {
                kms.frame_pending = queued;
                if queued {
                    kms.last_damage = Instant::now();
                }
                if let (Some(vnc), Some((w, h, pixels))) = (self.vnc.clone(), vnc_copy) {
                    vnc.publish(w, h, pixels);
                }
            }
            Err(err) => tracing::warn!("render failed: {err}"),
        }

        if !kms.frame_pending && !kms.timer_armed {
            kms.timer_armed = true;
            // Stay at 60 Hz while damage keeps flowing; back off to ~4 Hz when
            // the desktop is truly idle. Compositor commits re-render through
            // this same loop, so a slow tick adds latency to the next change.
            let delay = if kms.last_damage.elapsed() < Duration::from_millis(500) {
                IDLE_RECHECK
            } else {
                IDLE_IDLE
            };
            let armed =
                self.loop_handle
                    .insert_source(Timer::from_duration(delay), |_, _, data| {
                        if let Some(kms) = data.state.kms.as_mut() {
                            kms.timer_armed = false;
                        }
                        data.state.send_frames();
                        data.state.render_kms();
                        TimeoutAction::Drop
                    });
            if armed.is_err() {
                self.kms.as_mut().unwrap().timer_armed = false;
            }
        }

        self.space.refresh();
        self.popups.cleanup();
        let _ = self.display_handle.flush_clients();
    }

    fn send_frames(&mut self) {
        let Some(output) = self.kms.as_ref().map(|kms| kms.output.clone()) else {
            return;
        };
        let elapsed = self.start_time.elapsed();
        self.space.elements().for_each(|window| {
            window.send_frame(&output, elapsed, Some(Duration::ZERO), |_, _| {
                Some(output.clone())
            })
        });
    }
}

impl DmabufHandler for Rros {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self
            .kms
            .as_mut()
            .expect("dmabuf global only exists with the kms backend")
            .dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        let imported = self
            .kms
            .as_mut()
            .is_some_and(|kms| kms.renderer.import_dmabuf(&dmabuf, None).is_ok());
        if imported {
            let _ = notifier.successful::<Rros>();
        } else {
            notifier.failed();
        }
    }
}

delegate_dmabuf!(Rros);
