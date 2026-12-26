//! Diddy patch: the pixels of a window icon. No GPUI in here, so that `crates/diddy/tests/icon_pixels.rs`
//! can include it.

/// Straight RGBA as `wl_shm`'s `argb8888`: 0xAARRGGBB in little endian, with the colours multiplied
/// by the alpha. `None` unless there are `side` × `side` pixels, as the compositor ends the
/// connection of a program whose icon is not square.
pub(crate) fn argb8888(rgba: &[u8], side: u32) -> Option<Vec<u8>> {
    let side = usize::try_from(side).ok().filter(|side| *side > 0)?;
    if rgba.len() != side.checked_mul(side)?.checked_mul(4)? {
        return None;
    }
    let pixels = rgba.as_chunks::<4>().0.iter().flat_map(|px| {
        let faded = |colour: u8| {
            let (colour, alpha) = (u16::from(colour), u16::from(px[3]));
            ((colour * alpha + 127) / 255) as u8
        };
        [faded(px[2]), faded(px[1]), faded(px[0]), px[3]]
    });
    Some(pixels.collect())
}
