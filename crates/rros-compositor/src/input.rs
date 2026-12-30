use smithay::{
    backend::{
        input::{
            AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputBackend, InputEvent,
            KeyState, KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent, PointerMotionEvent,
            TouchEvent,
        },
        session::Session,
    },
    input::{
        keyboard::{FilterResult, Keysym},
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
        touch,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, SERIAL_COUNTER, Serial},
};

use std::time::Instant;

use crate::state::Rros;

impl Rros {
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        // User activity keeps the render loop at full rate — otherwise the
        // idle backoff would add latency to the next cursor move or keypress.
        if let Some(kms) = self.kms.as_mut() {
            kms.last_damage = Instant::now();
        }
        match event {
            InputEvent::Keyboard { event, .. } => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time_msec(&event);
                let pressed = event.state() == KeyState::Pressed;

                let action = self.seat.get_keyboard().unwrap().input(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |_, modifiers, handle| {
                        let keysym = handle.modified_sym();
                        if !pressed {
                            FilterResult::Forward
                        } else if modifiers.ctrl && modifiers.alt && keysym == Keysym::BackSpace {
                            FilterResult::Intercept(KeyAction::Quit)
                        } else if (Keysym::XF86_Switch_VT_1.raw()..=Keysym::XF86_Switch_VT_12.raw())
                            .contains(&keysym.raw())
                        {
                            FilterResult::Intercept(KeyAction::SwitchVt(
                                (keysym.raw() - Keysym::XF86_Switch_VT_1.raw() + 1) as i32,
                            ))
                        } else {
                            FilterResult::Forward
                        }
                    },
                );
                match action {
                    Some(KeyAction::Quit) => self.loop_signal.stop(),
                    Some(KeyAction::SwitchVt(vt)) => {
                        if let Some(kms) = self.kms.as_mut()
                            && let Err(err) = kms.session.change_vt(vt)
                        {
                            tracing::warn!("failed to switch to vt {vt}: {err}");
                        }
                    }
                    None => {}
                }
            }
            InputEvent::PointerMotion { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let mut pos = pointer.current_location() + event.delta();
                if let Some(geo) = self
                    .space
                    .outputs()
                    .next()
                    .and_then(|o| self.space.output_geometry(o))
                {
                    pos.x = pos
                        .x
                        .clamp(geo.loc.x as f64, (geo.loc.x + geo.size.w - 1) as f64);
                    pos.y = pos
                        .y
                        .clamp(geo.loc.y as f64, (geo.loc.y + geo.size.h - 1) as f64);
                }
                let under = self.surface_under(pos);
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);

                // Focus follows mouse: hovering a different toplevel focuses it.
                // Panel and desktop are ignored so keyboard focus is kept.
                if self.focus_follows_mouse && !pointer.is_grabbed() {
                    let under = self
                        .space
                        .element_under(pos)
                        .map(|(w, _)| w.clone())
                        .filter(|w| !crate::shell::is_panel(w));
                    if let Some(window) = under
                        && self.focused_window().as_ref() != Some(&window)
                    {
                        self.focus_window_at(pos, SERIAL_COUNTER.next_serial());
                    }
                }
            }
            InputEvent::TouchDown { event, .. } => {
                let (Some(touch), Some(pos)) = (self.seat.get_touch(), self.touch_location(&event))
                else {
                    return;
                };
                let serial = SERIAL_COUNTER.next_serial();
                self.focus_window_at(pos, serial);
                let under = self.surface_under(pos);
                touch.down(
                    self,
                    under,
                    &touch::DownEvent {
                        slot: event.slot(),
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
            }
            InputEvent::TouchMotion { event, .. } => {
                let (Some(touch), Some(pos)) = (self.seat.get_touch(), self.touch_location(&event))
                else {
                    return;
                };
                let under = self.surface_under(pos);
                touch.motion(
                    self,
                    under,
                    &touch::MotionEvent {
                        slot: event.slot(),
                        location: pos,
                        time: event.time_msec(),
                    },
                );
            }
            InputEvent::TouchUp { event, .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.up(
                        self,
                        &touch::UpEvent {
                            slot: event.slot(),
                            serial: SERIAL_COUNTER.next_serial(),
                            time: event.time_msec(),
                        },
                    );
                }
            }
            InputEvent::TouchFrame { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.frame(self);
                }
            }
            InputEvent::TouchCancel { .. } => {
                if let Some(touch) = self.seat.get_touch() {
                    touch.cancel(self);
                }
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let output = self.space.outputs().next().unwrap();

                let output_geo = self.space.output_geometry(output).unwrap();

                let pos = event.position_transformed(output_geo.size) + output_geo.loc.to_f64();

                let serial = SERIAL_COUNTER.next_serial();

                let pointer = self.seat.get_pointer().unwrap();

                let under = self.surface_under(pos);

                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerButton { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();

                if ButtonState::Pressed == button_state && !pointer.is_grabbed() {
                    self.dismiss_popup_on_press(pointer.current_location());
                    self.focus_window_at(pointer.current_location(), serial);
                }

                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time_msec(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerAxis { event, .. } => {
                let source = event.source();

                let horizontal_amount = event.amount(Axis::Horizontal).unwrap_or_else(|| {
                    event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.
                });
                let vertical_amount = event.amount(Axis::Vertical).unwrap_or_else(|| {
                    event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.
                });
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                let mut frame = AxisFrame::new(event.time_msec()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_amount_discrete {
                        frame = frame.v120(Axis::Horizontal, discrete as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_amount_discrete {
                        frame = frame.v120(Axis::Vertical, discrete as i32);
                    }
                }

                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }

        // Render immediately on input — the idle backoff may have armed a slow
        // timer, and pointer motion shouldn't wait for it. Bounded by
        // frame_pending, so at most one extra frame per vblank.
        self.render_kms();
    }

    fn focus_window_at(&mut self, pos: Point<f64, Logical>, _serial: Serial) {
        match self.space.element_under(pos).map(|(w, _)| w.clone()) {
            // Clicking the panel or a popup must not steal focus, so taskbar
            // buttons know which app is active.
            Some(window)
                if crate::shell::is_panel(&window)
                    || crate::shell::role(&window) == crate::shell::Role::Popup => {}
            Some(window) => self.focus_window(Some(window)),
            None => {
                let serial = SERIAL_COUNTER.next_serial();
                self.seat.get_keyboard().unwrap().set_focus(
                    self,
                    Option::<WlSurface>::None,
                    serial,
                );
                self.space.elements().for_each(|window| {
                    window.set_activated(false);
                    window.toplevel().unwrap().send_pending_configure();
                });
            }
        }
    }

    fn touch_location<B: InputBackend, E: AbsolutePositionEvent<B>>(
        &self,
        event: &E,
    ) -> Option<Point<f64, Logical>> {
        let geo = self.space.output_geometry(self.space.outputs().next()?)?;
        Some(event.position_transformed(geo.size) + geo.loc.to_f64())
    }
}

enum KeyAction {
    Quit,
    SwitchVt(i32),
}
