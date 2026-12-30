use std::error::Error;

use smithay::{
    backend::{
        allocator::Fourcc,
        renderer::{
            element::{
                Kind,
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                render_elements,
                surface::WaylandSurfaceRenderElement,
            },
            gles::GlesRenderer,
        },
    },
    desktop::{
        Space, Window,
        space::{SpaceRenderElements, space_render_elements},
    },
    input::pointer::{CursorIcon, CursorImageStatus},
    output::Output,
    utils::{Logical, Point, Rectangle, Transform},
};

const WALLPAPER_HEIGHT: i32 = 256;
pub const CLEAR_COLOR: [f32; 4] = [0.12, 0.12, 0.14, 1.0];

render_elements! {
    pub OutputElement<=GlesRenderer>;
    Space=SpaceRenderElements<GlesRenderer, WaylandSurfaceRenderElement<GlesRenderer>>,
    Memory=MemoryRenderBufferRenderElement<GlesRenderer>,
}

/// Elements for one output, front to back: cursor, windows, logo, wallpaper.
pub fn output_elements(
    renderer: &mut GlesRenderer,
    space: &Space<Window>,
    output: &Output,
    wallpaper: &MemoryRenderBuffer,
    logo: Option<(&MemoryRenderBuffer, i32, i32)>,
    cursor: Option<(&MemoryRenderBuffer, Point<f64, Logical>)>,
) -> Result<Vec<OutputElement>, Box<dyn Error>> {
    let mut elements = Vec::new();
    if let Some((buffer, location)) = cursor {
        elements.push(OutputElement::Memory(
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                location.to_physical(1.0),
                buffer,
                None,
                None,
                None,
                Kind::Cursor,
            )?,
        ));
    }
    elements.extend(
        space_render_elements(renderer, [space], output, 1.0)?
            .into_iter()
            .map(OutputElement::Space),
    );
    if let Some(geometry) = space.output_geometry(output) {
        if let Some((logo, lw, lh)) = logo {
            const LOGO_SCALE: f64 = 0.6;
            const LOGO_LIFT: i32 = 60;
            let (dw, dh) = (
                (lw as f64 * LOGO_SCALE) as i32,
                (lh as f64 * LOGO_SCALE) as i32,
            );
            let loc = (
                (geometry.size.w - dw) as f64 / 2.0,
                (geometry.size.h - dh) as f64 / 2.0 - LOGO_LIFT as f64,
            );
            elements.push(OutputElement::Memory(
                MemoryRenderBufferRenderElement::from_buffer(
                    renderer,
                    loc,
                    logo,
                    None,
                    Some(Rectangle::from_size((lw as f64, lh as f64).into())),
                    Some((dw, dh).into()),
                    Kind::Unspecified,
                )?,
            ));
        }
        elements.push(OutputElement::Memory(
            MemoryRenderBufferRenderElement::from_buffer(
                renderer,
                (0.0, 0.0),
                wallpaper,
                None,
                Some(Rectangle::from_size((1.0, WALLPAPER_HEIGHT as f64).into())),
                Some(geometry.size),
                Kind::Unspecified,
            )?,
        ));
    }
    Ok(elements)
}

const LOGO_PNG: &[u8] = include_bytes!("../assets/rustypios-logo.png");

/// Desktop logo decoded from the embedded PNG; drawn centered on the wallpaper.
/// Returns the buffer and its pixel size (MemoryRenderBuffer doesn't expose it).
pub fn logo_buffer() -> Option<(MemoryRenderBuffer, i32, i32)> {
    let decoder = png::Decoder::new(std::io::Cursor::new(LOGO_PNG));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba {
        return None;
    }
    let rgba = &buf[..info.buffer_size()];
    let mut pixels = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        // PNG is R,G,B,A; Argb8888 fourcc wants B,G,R,A in memory.
        pixels.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }
    let buffer = MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Argb8888,
        (info.width as i32, info.height as i32),
        1,
        Transform::Normal,
        None,
    );
    Some((buffer, info.width as i32, info.height as i32))
}

/// Wallpaper gradient presets (top → bottom RGB), selectable via IPC.
pub const WALLPAPER_PRESETS: [([f32; 3], [f32; 3]); 4] = [
    ([29.0, 18.0, 58.0], [138.0, 43.0, 85.0]),  // dusk purple
    ([14.0, 26.0, 51.0], [31.0, 111.0, 139.0]), // ocean
    ([36.0, 20.0, 16.0], [138.0, 75.0, 31.0]),  // ember
    ([16.0, 36.0, 28.0], [46.0, 107.0, 79.0]),  // forest
];

/// A vertical gradient stored as a 1 pixel wide strip and stretched over the output.
pub fn wallpaper_buffer(preset: u8) -> MemoryRenderBuffer {
    const H: i32 = WALLPAPER_HEIGHT;
    let (top, bottom) = WALLPAPER_PRESETS[(preset as usize) % WALLPAPER_PRESETS.len()];
    let mut pixels = Vec::with_capacity((H * 4) as usize);
    for y in 0..H {
        let t = y as f32 / (H - 1) as f32;
        let channel = |i: usize| (top[i] + (bottom[i] - top[i]) * t) as u8;
        pixels.extend_from_slice(&[channel(2), channel(1), channel(0), 0xff]);
    }
    MemoryRenderBuffer::from_slice(
        &pixels,
        Fourcc::Argb8888,
        (1, H),
        1,
        Transform::Normal,
        None,
    )
}

pub fn cursor_buffer() -> MemoryRenderBuffer {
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

/// Cursor shapes the compositor can draw. Index into `cursor_buffers()`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CursorKind {
    Arrow,
    /// ↔ horizontal double arrow (left/right window edges)
    EastWest,
    /// ⇕ vertical double arrow (top/bottom window edges)
    NorthSouth,
    /// ╲ diagonal double arrow (top-left / bottom-right corners)
    DiagDown,
    /// ╱ diagonal double arrow (top-right / bottom-left corners)
    DiagUp,
    /// I-beam (text fields, client-requested)
    Text,
}

impl CursorKind {
    pub fn index(self) -> usize {
        self as usize
    }
}

/// Hotspot (pointer position within the bitmap) per cursor kind.
pub const CURSOR_HOTSPOTS: [(i32, i32); 6] =
    [(0, 0), (11, 11), (11, 11), (11, 11), (11, 11), (11, 11)];

/// Rasterize a cursor bitmap: white fill, black 1px outline, transparent rest.
fn cursor_raster(w: i32, h: i32, inside: impl Fn(f64, f64) -> bool) -> MemoryRenderBuffer {
    let mut on = vec![false; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            on[(y * w + x) as usize] = inside(x as f64 + 0.5, y as f64 + 0.5);
        }
    }
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let i = (y * w + x) as usize;
            let fill = on[i];
            let edge = !fill
                && [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| {
                    let (nx, ny) = (x + dx, y + dy);
                    nx >= 0 && ny >= 0 && nx < w && ny < h && on[(ny * w + nx) as usize]
                });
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
        (w, h),
        1,
        Transform::Normal,
        None,
    )
}

/// Double-headed arrow along unit direction (dx, dy), centered in a 23×23 bitmap.
fn double_arrow_buffer(dx: f64, dy: f64) -> MemoryRenderBuffer {
    const S: i32 = 23;
    let c = S as f64 / 2.0;
    let len = (dx * dx + dy * dy).sqrt();
    let (ux, uy) = (dx / len, dy / len);
    let (nx, ny) = (-uy, ux);
    cursor_raster(S, S, move |x, y| {
        let px = x - c;
        let py = y - c;
        let t = (px * ux + py * uy).abs();
        let s = (px * nx + py * ny).abs();
        const SHAFT_HW: f64 = 1.5;
        const SHAFT_HALF: f64 = 6.0;
        const HEAD_LEN: f64 = 4.5;
        const HEAD_HW: f64 = 4.2;
        if t <= SHAFT_HALF {
            s <= SHAFT_HW
        } else if t <= SHAFT_HALF + HEAD_LEN {
            let u = (t - SHAFT_HALF) / HEAD_LEN;
            s <= HEAD_HW * (1.0 - u)
        } else {
            false
        }
    })
}

/// Capital-I text cursor: vertical stem with top/bottom serifs.
fn ibeam_buffer() -> MemoryRenderBuffer {
    const S: i32 = 23;
    let c = S as f64 / 2.0;
    cursor_raster(S, S, move |x, y| {
        let px = x - c;
        let py = y - c;
        let stem = px.abs() <= 1.5 && py.abs() <= 9.0;
        let serif = px.abs() <= 5.5 && py.abs() >= 6.5 && py.abs() <= 9.5;
        stem || serif
    })
}

/// All cursor bitmaps, indexed by `CursorKind::index()`.
pub fn cursor_buffers() -> [MemoryRenderBuffer; 6] {
    let d = std::f64::consts::FRAC_1_SQRT_2;
    [
        cursor_buffer(),
        double_arrow_buffer(1.0, 0.0),
        double_arrow_buffer(0.0, 1.0),
        double_arrow_buffer(d, d),
        double_arrow_buffer(d, -d),
        ibeam_buffer(),
    ]
}

/// Pick the cursor shape for a pointer position: resize arrows near app-window
/// edges/corners (macOS style), the plain arrow everywhere else.
pub fn cursor_kind_at(space: &Space<Window>, pos: Point<f64, Logical>) -> CursorKind {
    const EDGE: f64 = 8.0;
    for window in space.elements().rev() {
        // element_geometry is the window's content rect in space coordinates.
        let Some(geo) = space.element_geometry(window) else {
            continue;
        };
        let x0 = geo.loc.x as f64;
        let y0 = geo.loc.y as f64;
        let x1 = x0 + geo.size.w as f64;
        let y1 = y0 + geo.size.h as f64;
        if pos.x < x0 - EDGE || pos.x > x1 + EDGE || pos.y < y0 - EDGE || pos.y > y1 + EDGE {
            continue;
        }
        if crate::shell::role(window) != crate::shell::Role::App {
            return CursorKind::Arrow;
        }
        let near_l = pos.x - x0 <= EDGE;
        let near_r = x1 - pos.x <= EDGE;
        let near_t = pos.y - y0 <= EDGE;
        let near_b = y1 - pos.y <= EDGE;
        let vert = (near_l || near_r) && pos.y >= y0 - EDGE && pos.y <= y1 + EDGE;
        let horz = (near_t || near_b) && pos.x >= x0 - EDGE && pos.x <= x1 + EDGE;
        return match (vert, horz) {
            (true, true) => {
                if (near_l && near_t) || (near_r && near_b) {
                    CursorKind::DiagDown
                } else {
                    CursorKind::DiagUp
                }
            }
            (true, false) => CursorKind::EastWest,
            (false, true) => CursorKind::NorthSouth,
            _ => CursorKind::Arrow,
        };
    }
    CursorKind::Arrow
}

/// Map a client-requested cursor shape (cursor-shape-v1 / wlr cursor protocol)
/// onto the bitmaps we can draw. Unmapped icons fall back to the arrow.
pub fn cursor_kind_for_icon(icon: CursorIcon) -> CursorKind {
    use CursorIcon as I;
    match icon {
        I::Text | I::VerticalText => CursorKind::Text,
        I::EResize | I::WResize | I::EwResize | I::ColResize => CursorKind::EastWest,
        I::NResize | I::SResize | I::NsResize | I::RowResize => CursorKind::NorthSouth,
        I::NwseResize | I::NwResize | I::SeResize => CursorKind::DiagDown,
        I::NeswResize | I::NeResize | I::SwResize => CursorKind::DiagUp,
        _ => CursorKind::Arrow,
    }
}

/// Resolve the cursor to draw: a client-requested shape wins while the pointer
/// is over an app window (so I-beam shows over text fields), then edge-resize
/// detection, then the plain arrow. `None` hides the cursor entirely.
pub fn resolve_cursor_kind(
    space: &Space<Window>,
    pos: Point<f64, Logical>,
    status: &CursorImageStatus,
) -> Option<CursorKind> {
    let over_app = space
        .element_under(pos)
        .is_some_and(|(w, _)| crate::shell::role(w) == crate::shell::Role::App);
    if over_app {
        match status {
            CursorImageStatus::Hidden => return None,
            // Default means "no preference" — fall through to edge detection.
            CursorImageStatus::Named(CursorIcon::Default) => {}
            CursorImageStatus::Named(icon) => {
                return Some(cursor_kind_for_icon(*icon));
            }
            // Client-drawn cursor surfaces aren't supported; use our bitmaps.
            CursorImageStatus::Surface(_) => {}
        }
    }
    Some(cursor_kind_at(space, pos))
}
