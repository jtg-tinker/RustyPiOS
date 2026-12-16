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

/// A vertical gradient stored as a 1 pixel wide strip and stretched over the output.
pub fn wallpaper_buffer() -> MemoryRenderBuffer {
    const H: i32 = WALLPAPER_HEIGHT;
    const TOP: [f32; 3] = [0x1d as f32, 0x12 as f32, 0x3a as f32];
    const BOTTOM: [f32; 3] = [0x8a as f32, 0x2b as f32, 0x55 as f32];
    let mut pixels = Vec::with_capacity((H * 4) as usize);
    for y in 0..H {
        let t = y as f32 / (H - 1) as f32;
        let channel = |i: usize| (TOP[i] + (BOTTOM[i] - TOP[i]) * t) as u8;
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
