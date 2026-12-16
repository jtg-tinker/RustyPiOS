use std::{error::Error, time::Duration};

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
            Bind, ImportDma,
            damage::OutputDamageTracker,
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
            },
            gles::GlesRenderer,
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{all_gpus, primary_gpu},
    },
    delegate_dmabuf,
    desktop::space::render_output,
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
    utils::{DeviceFd, Transform},
    wayland::dmabuf::{
        DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier,
    },
};

use crate::{CalloopData, Rros};

const CLEAR_COLOR: [f32; 4] = [0.12, 0.12, 0.14, 1.0];
const IDLE_RECHECK: Duration = Duration::from_millis(16);

pub struct Kms {
    pub session: LibSeatSession,
    drm: DrmDevice,
    renderer: GlesRenderer,
    surface: GbmBufferedSurface<GbmAllocator<DrmDeviceFd>, ()>,
    output: Output,
    damage_tracker: OutputDamageTracker,
    cursor: MemoryRenderBuffer,
    dmabuf_state: DmabufState,
    _dmabuf_global: DmabufGlobal,
    active: bool,
    frame_pending: bool,
    timer_armed: bool,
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
        cursor: cursor_buffer(),
        dmabuf_state,
        _dmabuf_global: dmabuf_global,
        active: true,
        frame_pending: false,
        timer_armed: false,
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

fn cursor_buffer() -> MemoryRenderBuffer {
    const W: i32 = 13;
    const H: i32 = 19;
    let inside = |x: i32, y: i32| x >= 0 && y >= 0 && x <= y && y * 11 <= 17 * 11 - x * 6;
    let mut pixels = Vec::with_capacity((W * H * 4) as usize);
    for y in 0..H {
        for x in 0..W {
            let (px, py) = (x - 1, y - 1);
            let fill = inside(px, py);
            let edge = !fill
                && [(-1, 0), (1, 0), (0, -1), (0, 1)]
                    .iter()
                    .any(|(dx, dy)| inside(px + dx, py + dy));
            pixels.extend_from_slice(match (fill, edge) {
                (true, _) => &[0xff, 0xff, 0xff, 0xff],
                (_, true) => &[0x00, 0x00, 0x00, 0xff],
                _ => &[0x00, 0x00, 0x00, 0x00],
            });
        }
    }
    MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Argb8888,
        (W, H),
        1,
        Transform::Normal,
        None,
    )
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
        let queued = (|| -> Result<bool, Box<dyn Error>> {
            let (mut dmabuf, age) = kms.surface.next_buffer()?;
            let cursor = MemoryRenderBufferRenderElement::from_buffer(
                &mut kms.renderer,
                pointer_location.to_physical(1.0),
                &kms.cursor,
                None,
                None,
                None,
                Kind::Cursor,
            )?;
            let (damage, sync) = {
                let mut framebuffer = kms.renderer.bind(&mut dmabuf)?;
                let result = render_output::<_, MemoryRenderBufferRenderElement<GlesRenderer>, _, _>(
                    &kms.output,
                    &mut kms.renderer,
                    &mut framebuffer,
                    1.0,
                    age as usize,
                    [&self.space],
                    &[cursor],
                    &mut kms.damage_tracker,
                    CLEAR_COLOR,
                )?;
                (result.damage.cloned(), result.sync)
            };
            if damage.is_none() {
                return Ok(false);
            }
            kms.surface.queue_buffer(Some(sync), damage, ())?;
            Ok(true)
        })();

        match queued {
            Ok(true) => kms.frame_pending = true,
            Ok(false) => {}
            Err(err) => tracing::warn!("render failed: {err}"),
        }

        if !kms.frame_pending && !kms.timer_armed {
            kms.timer_armed = true;
            let armed =
                self.loop_handle
                    .insert_source(Timer::from_duration(IDLE_RECHECK), |_, _, data| {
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
