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

/// Elements for one output, front to back: cursor, windows, wallpaper.
pub fn output_elements(
    renderer: &mut GlesRenderer,
    space: &Space<Window>,
    output: &Output,
    wallpaper: &MemoryRenderBuffer,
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

/// Wallpaper gradient presets (top → bottom RGB), selectable via IPC.
pub const WALLPAPER_PRESETS: [([f32; 3], [f32; 3]); 4] = [
    ([29.0, 18.0, 58.0], [138.0, 43.0, 85.0]),   // dusk purple
    ([14.0, 26.0, 51.0], [31.0, 111.0, 139.0]),  // ocean
    ([36.0, 20.0, 16.0], [138.0, 75.0, 31.0]),   // ember
    ([16.0, 36.0, 28.0], [46.0, 107.0, 79.0]),   // forest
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
