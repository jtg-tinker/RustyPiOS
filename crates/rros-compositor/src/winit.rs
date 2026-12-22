use std::time::Duration;

use smithay::{
    backend::{
        egl::context::GlAttributes,
        renderer::{damage::OutputDamageTracker, gles::GlesRenderer},
        winit::{self, WinitEvent},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{
        calloop::EventLoop,
        winit::{dpi::LogicalSize, window::Window},
    },
    utils::{Rectangle, Transform},
};

use crate::{
    CalloopData, Rros,
    render::{CLEAR_COLOR, output_elements},
};

pub fn init_winit(
    event_loop: &mut EventLoop<'static, CalloopData>,
    data: &mut CalloopData,
) -> Result<(), Box<dyn std::error::Error>> {
    let display_handle = &mut data.display_handle;
    let state = &mut data.state;

    let (mut backend, winit) = winit::init_from_attributes_with_gl_attr::<GlesRenderer>(
        Window::default_attributes()
            .with_inner_size(LogicalSize::new(1280.0, 720.0))
            .with_title("RustyPiOS"),
        GlAttributes {
            version: (2, 0),
            profile: None,
            debug: false,
            vsync: false,
        },
    )?;

    let mode = Mode {
        size: backend.window_size(),
        refresh: 60_000,
    };

    let output = Output::new(
        "winit".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "RustyPiOS".into(),
            model: "Nested".into(),
        },
    );
    let _global = output.create_global::<Rros>(display_handle);
    output.change_current_state(
        Some(mode),
        Some(Transform::Flipped180),
        None,
        Some((0, 0).into()),
    );
    output.set_preferred(mode);

    state.space.map_output(&output, (0, 0));

    let mut damage_tracker = OutputDamageTracker::from_output(&output);

    event_loop
        .handle()
        .insert_source(winit, move |event, _, data| {
            let display = &mut data.display_handle;
            let state = &mut data.state;

            match event {
                WinitEvent::Resized { size, .. } => {
                    output.change_current_state(
                        Some(Mode {
                            size,
                            refresh: 60_000,
                        }),
                        None,
                        None,
                        None,
                    );
                }
                WinitEvent::Input(event) => state.process_input_event(event),
                WinitEvent::Redraw => {
                    let size = backend.window_size();
                    let damage = Rectangle::from_size(size);

                    let elements = output_elements(
                        backend.renderer(),
                        &state.space,
                        &output,
                        &state.wallpaper,
                        state.logo.as_ref().map(|(b, w, h)| (b, *w, *h)),
                        None,
                    )
                    .unwrap();
                    {
                        let (renderer, mut framebuffer) = backend.bind().unwrap();
                        damage_tracker
                            .render_output(renderer, &mut framebuffer, 0, &elements, CLEAR_COLOR)
                            .unwrap();
                    }
                    backend.submit(Some(&[damage])).unwrap();

                    state.space.elements().for_each(|window| {
                        window.send_frame(
                            &output,
                            state.start_time.elapsed(),
                            Some(Duration::ZERO),
                            |_, _| Some(output.clone()),
                        )
                    });

                    state.space.refresh();
                    state.popups.cleanup();
                    let _ = display.flush_clients();

                    // Ask for redraw to schedule new frame.
                    backend.window().request_redraw();
                }
                WinitEvent::CloseRequested => {
                    state.loop_signal.stop();
                }
                _ => (),
            };
        })?;

    Ok(())
}
