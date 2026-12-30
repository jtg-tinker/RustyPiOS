// Minimal RFB (VNC) server: shares the compositor's rendered frames and feeds
// client input back into the seat. Dev/testing aid — security type is "None",
// so only use on trusted networks. Enable with --vnc[=PORT] or RROS_VNC[=PORT].

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use smithay::{
    backend::input::{Axis, AxisSource, ButtonState, KeyState},
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    reexports::calloop::channel::{self, Channel, Sender},
    utils::{Logical, Point, SERIAL_COUNTER},
};

use crate::Rros;

pub const DEFAULT_PORT: u16 = 5900;
/// How many horizontal bands the dirty-region check splits the frame into.
const BANDS: usize = 18;

#[derive(Debug)]
pub enum VncEvent {
    Pointer {
        x: i32,
        y: i32,
        mask: u8,
    },
    Key {
        keysym: u32,
        down: bool,
    },
    /// A client completed the handshake — wakes the loop so a fresh frame is
    /// captured instead of the client seeing a stale published frame.
    ClientConnected,
}

pub struct Frame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    /// XRGB8888 (little-endian: B, G, R, X per pixel)
    pub pixels: Vec<u8>,
}

pub struct Shared {
    seq: AtomicU64,
    frame: Mutex<Option<Arc<Frame>>>,
    clients: AtomicUsize,
    enabled: AtomicBool,
    pub input_tx: Sender<VncEvent>,
}

impl Shared {
    pub fn publish(&self, width: u32, height: u32, pixels: Vec<u8>) {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed) + 1;
        *self.frame.lock().unwrap() = Some(Arc::new(Frame {
            seq,
            width,
            height,
            pixels,
        }));
    }

    fn latest(&self) -> Option<Arc<Frame>> {
        self.frame.lock().unwrap().clone()
    }

    pub fn client_count(&self) -> usize {
        self.clients.load(Ordering::Relaxed)
    }

    /// Whether screen sharing is enabled. When off, new connections are
    /// dropped and no frames are captured.
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
    }
}

/// Start the VNC listener on `port`. Returns the shared state the compositor
/// publishes frames to, plus the channel receiver for client input events.
pub fn start(port: u16) -> std::io::Result<(Arc<Shared>, Channel<VncEvent>)> {
    let listener = TcpListener::bind(("0.0.0.0", port))?;
    let (input_tx, input_rx) = channel::channel();
    let shared = Arc::new(Shared {
        seq: AtomicU64::new(0),
        frame: Mutex::new(None),
        clients: AtomicUsize::new(0),
        enabled: AtomicBool::new(true),
        input_tx,
    });

    let s = Arc::clone(&shared);
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    if !s.enabled() {
                        continue; // dropped: sharing is disabled
                    }
                    let s = Arc::clone(&s);
                    s.clients.fetch_add(1, Ordering::Relaxed);
                    thread::spawn(move || {
                        let _ = handle_client(stream, s.clone());
                        s.clients.fetch_sub(1, Ordering::Relaxed);
                    });
                }
                Err(err) => tracing::warn!("vnc accept: {err}"),
            }
        }
    });

    tracing::info!("vnc: listening on :{port} (no auth)");
    Ok((shared, input_rx))
}

fn handle_client(mut stream: TcpStream, shared: Arc<Shared>) -> std::io::Result<()> {
    stream.set_nodelay(true)?;

    // --- handshake ----------------------------------------------------------
    stream.write_all(b"RFB 003.008\n")?;
    let mut buf = [0u8; 512];
    read_msg(&mut stream, &mut buf[..12])?;

    // Security: offer "None" only.
    stream.write_all(&[1, 1])?;
    read_msg(&mut stream, &mut buf[..1])?;
    stream.write_all(&0u32.to_be_bytes())?; // SecurityResult: OK

    // ClientInit (shared-session flag)
    read_msg(&mut stream, &mut buf[..1])?;

    // ServerInit: 32bpp truecolour, byte order R,G,B,A (glReadPixels RGBA).
    let first = loop {
        if let Some(frame) = shared.latest() {
            break frame;
        }
        thread::sleep(Duration::from_millis(50));
    };
    let mut header = Vec::with_capacity(40);
    header.extend_from_slice(&(first.width as u16).to_be_bytes());
    header.extend_from_slice(&(first.height as u16).to_be_bytes());
    header.extend_from_slice(&[32, 24, 0, 1]); // bpp, depth, little-endian, truecolour
    for max in [255u16; 3] {
        header.extend_from_slice(&max.to_be_bytes());
    }
    header.extend_from_slice(&[0, 8, 16]); // r/g/b shifts
    header.extend_from_slice(&[0, 0, 0]); // padding
    header.extend_from_slice(&9u32.to_be_bytes());
    header.extend_from_slice(b"RustyPiOS");
    stream.write_all(&header)?;

    // Wake the compositor so render_kms captures a fresh frame for us.
    let _ = shared.input_tx.send(VncEvent::ClientConnected);
    let connect_seq = first.seq;
    let connected_at = Instant::now();

    // --- main loop ----------------------------------------------------------
    let mut requested = Rect {
        x: 0,
        y: 0,
        w: first.width,
        h: first.height,
    };
    let mut incremental = true;
    let mut update_wanted = false;
    let mut last_sent: Option<Arc<Frame>> = None;
    let mut warned_pixfmt = false;

    stream.set_read_timeout(Some(Duration::from_millis(30)))?;
    loop {
        match read_byte(&mut stream)? {
            Some(0) => {
                // SetPixelFormat: pad 3 + 16-byte pixfmt. We always send our
                // native 32bpp; just warn if the client requested something else.
                read_msg(&mut stream, &mut buf[..19])?;
                // pixfmt: bpp u8, depth u8, bigendian u8, truecolour u8, ...
                if !warned_pixfmt && (buf[3] != 32 || buf[4] != 24 || buf[6] != 1) {
                    tracing::warn!("vnc: client requested non-native pixel format");
                    warned_pixfmt = true;
                }
            }
            Some(1) => {
                // SetColorMapEntries: pad + first u16 + count u16 + count*6
                read_msg(&mut stream, &mut buf[..5])?;
                let n = u16::from_be_bytes([buf[3], buf[4]]) as usize;
                read_msg(&mut stream, &mut vec![0u8; n.saturating_mul(6)])?;
            }
            Some(2) => {
                // SetEncodings: pad u8 + count u16 + count * 4-byte encodings.
                read_msg(&mut stream, &mut buf[..3])?;
                let n = u16::from_be_bytes([buf[1], buf[2]]) as usize;
                read_msg(
                    &mut stream,
                    &mut vec![0u8; n.saturating_mul(4).min(1 << 16)],
                )?;
            }
            Some(3) => {
                // FramebufferUpdateRequest
                read_msg(&mut stream, &mut buf[..9])?;
                incremental = buf[0] != 0;
                requested = Rect {
                    x: u16::from_be_bytes([buf[1], buf[2]]) as u32,
                    y: u16::from_be_bytes([buf[3], buf[4]]) as u32,
                    w: u16::from_be_bytes([buf[5], buf[6]]) as u32,
                    h: u16::from_be_bytes([buf[7], buf[8]]) as u32,
                };
                update_wanted = true;
            }
            Some(4) => {
                // KeyEvent: down u8, pad 2, keysym u32
                read_msg(&mut stream, &mut buf[..7])?;
                let keysym = u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]);
                let _ = shared.input_tx.send(VncEvent::Key {
                    keysym,
                    down: buf[0] != 0,
                });
            }
            Some(5) => {
                // PointerEvent: mask u8, pad u8, x u16, y u16
                read_msg(&mut stream, &mut buf[..5])?;
                let _ = shared.input_tx.send(VncEvent::Pointer {
                    mask: buf[0],
                    x: u16::from_be_bytes([buf[1], buf[2]]) as i32,
                    y: u16::from_be_bytes([buf[3], buf[4]]) as i32,
                });
            }
            Some(6) => {
                // ClientCutText: pad 3 + len u32 + text
                read_msg(&mut stream, &mut buf[..7])?;
                let n = u32::from_be_bytes([buf[3], buf[4], buf[5], buf[6]]) as usize;
                read_msg(&mut stream, &mut vec![0u8; n.min(1 << 20)])?;
            }
            Some(_) => break, // unknown client message — drop the connection
            None => {
                // Poll tick: push a frame if the client asked for one.
                // A client's first update waits briefly for a frame published
                // after connect — otherwise it would get whatever stale frame
                // was last captured while nobody was connected.
                if update_wanted
                    && let Some(frame) = shared.latest()
                    && (!incremental || last_sent.as_ref().map(|f| f.seq) != Some(frame.seq))
                    && !(last_sent.is_none()
                        && frame.seq <= connect_seq
                        && connected_at.elapsed() < Duration::from_millis(1500))
                {
                    if let Err(err) =
                        send_update(&mut stream, &frame, last_sent.as_deref(), requested)
                    {
                        tracing::debug!("vnc client gone: {err}");
                        break;
                    }
                    last_sent = Some(frame);
                    update_wanted = false;
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

/// Send one FramebufferUpdate: whole rect if `prev` is missing/different size,
/// else only the bands whose contents changed since `prev` was sent.
fn send_update(
    stream: &mut TcpStream,
    frame: &Frame,
    prev: Option<&Frame>,
    req: Rect,
) -> std::io::Result<()> {
    // Clamp the request to the frame.
    let req = Rect {
        x: req.x.min(frame.width),
        y: req.y.min(frame.height),
        w: req.w.min(frame.width.saturating_sub(req.x)),
        h: req.h.min(frame.height.saturating_sub(req.y)),
    };
    let band_h = frame.height.div_ceil(BANDS as u32);
    let same_dims = prev.is_some_and(|p| p.width == frame.width && p.height == frame.height);

    let mut rects: Vec<Rect> = Vec::new();
    if !same_dims {
        rects.push(req);
    } else {
        let prev = prev.unwrap();
        for band in 0..BANDS as u32 {
            let top = (band * band_h).max(req.y);
            let bottom = ((band + 1) * band_h).min(req.y + req.h).min(frame.height);
            if top >= bottom {
                continue;
            }
            let row = frame.width as usize * 4;
            let a = &frame.pixels[top as usize * row..bottom as usize * row];
            let b = &prev.pixels[top as usize * row..bottom as usize * row];
            if a != b {
                rects.push(Rect {
                    x: req.x,
                    y: top,
                    w: req.w,
                    h: bottom - top,
                });
            }
        }
    }

    let mut out = Vec::with_capacity(4096);
    out.extend_from_slice(&[0, 0]); // msg type, pad
    out.extend_from_slice(&(rects.len() as u16).to_be_bytes());
    let row = frame.width as usize * 4;
    for r in &rects {
        out.extend_from_slice(&(r.x as u16).to_be_bytes());
        out.extend_from_slice(&(r.y as u16).to_be_bytes());
        out.extend_from_slice(&(r.w as u16).to_be_bytes());
        out.extend_from_slice(&(r.h as u16).to_be_bytes());
        out.extend_from_slice(&0i32.to_be_bytes()); // encoding: raw
        for y in r.y..r.y + r.h {
            out.extend_from_slice(
                &frame.pixels[y as usize * row + r.x as usize * 4
                    ..y as usize * row + (r.x + r.w) as usize * 4],
            );
        }
    }
    stream.write_all(&out)
}

/// Read one byte; Ok(None) on read timeout (our poll tick), Err on EOF/error.
fn read_byte(stream: &mut TcpStream) -> std::io::Result<Option<u8>> {
    let mut b = [0u8; 1];
    match stream.read(&mut b) {
        Ok(0) => Err(std::io::Error::new(
            std::io::ErrorKind::UnexpectedEof,
            "closed",
        )),
        Ok(_) => Ok(Some(b[0])),
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ) =>
        {
            Ok(None)
        }
        Err(err) => Err(err),
    }
}

/// Read a whole client message; retries through poll timeouts.
fn read_msg(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "closed",
                ));
            }
            Ok(n) => filled += n,
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

// --- compositor-side input injection -----------------------------------------

impl Rros {
    pub fn vnc_input(&mut self, event: VncEvent) {
        if let Some(kms) = self.kms.as_mut() {
            kms.last_damage = Instant::now();
        }
        let time = self.start_time.elapsed().as_millis() as u32;
        match event {
            VncEvent::ClientConnected => {
                // Request a capture on the next render so the new client gets a
                // fresh frame even while the desktop is idle.
                if let Some(kms) = self.kms.as_mut() {
                    kms.vnc_dirty = true;
                }
            }
            VncEvent::Pointer { x, y, mask } => {
                let mut pos = Point::<f64, Logical>::from((x as f64, y as f64));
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
                let pointer = self.seat.get_pointer().unwrap();
                let under = self.surface_under(pos);
                pointer.motion(
                    self,
                    under,
                    &MotionEvent {
                        location: pos,
                        serial: SERIAL_COUNTER.next_serial(),
                        time,
                    },
                );

                let old = self.vnc_button_mask;
                for (bit, code) in [(0x01u8, 0x110u32), (0x02, 0x112), (0x04, 0x111)] {
                    if (old ^ mask) & bit != 0 {
                        let state = if mask & bit != 0 {
                            if !pointer.is_grabbed() {
                                let serial = SERIAL_COUNTER.next_serial();
                                self.dismiss_popup_on_press(pos);
                                self.focus_window_for_vnc(pos, serial);
                            }
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        };
                        pointer.button(
                            self,
                            &ButtonEvent {
                                button: code,
                                state,
                                serial: SERIAL_COUNTER.next_serial(),
                                time,
                            },
                        );
                    }
                }

                // Wheel: RFB bits 3..6, sent as momentary press+release.
                for (bit, axis, dir) in [
                    (0x08u8, Axis::Vertical, -1.0f64),
                    (0x10, Axis::Vertical, 1.0),
                    (0x20, Axis::Horizontal, -1.0),
                    (0x40, Axis::Horizontal, 1.0),
                ] {
                    if mask & bit != 0 && old & bit == 0 {
                        let frame = AxisFrame::new(time)
                            .source(AxisSource::Wheel)
                            .value(axis, 15.0 * dir)
                            .v120(axis, dir as i32);
                        pointer.axis(self, frame);
                    }
                }
                self.vnc_button_mask = mask;
                pointer.frame(self);
            }
            VncEvent::Key { keysym, down } => {
                if let Some(code) = keysym_to_keycode(keysym) {
                    self.seat.get_keyboard().unwrap().input(
                        self,
                        code.into(),
                        if down {
                            KeyState::Pressed
                        } else {
                            KeyState::Released
                        },
                        SERIAL_COUNTER.next_serial(),
                        time,
                        |_, _, _| FilterResult::<()>::Forward,
                    );
                }
            }
        }

        self.render_kms();
    }

    fn focus_window_for_vnc(&mut self, pos: Point<f64, Logical>, _serial: smithay::utils::Serial) {
        // Mirror of input.rs focus_window_at: panel clicks keep focus.
        match self.space.element_under(pos).map(|(w, _)| w.clone()) {
            Some(window) if crate::shell::is_panel(&window) => {}
            Some(window) => self.focus_window(Some(window)),
            None => {}
        }
    }
}

/// RFB sends X11 keysyms; the seat wants xkb keycodes (evdev + 8). Reverse-map
/// through a default xkb keymap, caching results. Runs on the event-loop
/// thread only, so a thread_local keymap is fine (xkb objects aren't Send).
fn keysym_to_keycode(sym: u32) -> Option<u32> {
    use smithay::input::keyboard::{Keysym, xkb};

    thread_local! {
        static KSTATE: Option<xkb::State> = xkb::Keymap::new_from_names(
            &xkb::Context::new(xkb::CONTEXT_NO_FLAGS),
            "",
            "",
            "us",
            "",
            None,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )
        .map(|km| xkb::State::new(&km));
        static CACHE: std::cell::RefCell<HashMap<u32, Option<u32>>> =
            std::cell::RefCell::new(HashMap::new());
    }

    if let Some(cached) = CACHE.with(|c| c.borrow().get(&sym).copied()) {
        return cached;
    }

    let found = KSTATE.with(|ks| {
        ks.as_ref().and_then(|state| {
            let target = Keysym::new(sym);
            (8u32..=255)
                .map(xkb::Keycode::new)
                .find(|kc| state.key_get_one_sym(*kc) == target)
                .map(|kc| kc.raw())
        })
    });
    CACHE.with(|c| c.borrow_mut().insert(sym, found));
    found
}
