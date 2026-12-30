//! The Link and Emma still pictures (plan `plan-cats-in-the-app.md`).
//!
//! One shared helper turns an embedded PNG into an egui texture, loaded once
//! per egui context and cached in the context's own temp data: a new context
//! loads the picture again, and a broken picture logs one `warn!` per context
//! instead of failing again on every frame.

use egui::{Context, Id, TextureHandle, TextureOptions};
use log::warn;

/// The two cat pictures: Link while Pouncelot waits or connects, Emma when
/// something went wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cat {
    /// The waiting cat: the feed is on its way to a picture.
    Link,
    /// The failure cat: something went wrong.
    Emma,
}

/// Link, embedded so the app needs no files at runtime (192x192, 8-bit RGBA).
const LINK_PNG: &[u8] = include_bytes!("../../../../assets/cat-link.png");
/// Emma, embedded the same way (192x192, 8-bit RGBA).
const EMMA_PNG: &[u8] = include_bytes!("../../../../assets/cat-emma.png");

impl Cat {
    /// The embedded PNG bytes.
    fn png(&self) -> &'static [u8] {
        match self {
            Cat::Link => LINK_PNG,
            Cat::Emma => EMMA_PNG,
        }
    }

    /// The texture name, also the cache key in the context's temp data.
    fn name(&self) -> &'static str {
        match self {
            Cat::Link => "pouncelot-cat-link",
            Cat::Emma => "pouncelot-cat-emma",
        }
    }

    /// The cat's texture with LINEAR filtering, loaded once per egui context.
    /// `None` when the picture could not be decoded (logged once per context).
    pub(crate) fn texture(&self, ctx: &Context) -> Option<TextureHandle> {
        embedded_texture(ctx, self.name(), self.png(), TextureOptions::LINEAR)
    }
}

/// Decode an embedded PNG (straight, unmultiplied 8-bit RGBA) into a
/// `ColorImage`: the decoded bytes go in as they are.
pub(crate) fn decode_png(bytes: &[u8]) -> Result<egui::ColorImage, String> {
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .map_err(|error| format!("png header: {error}"))?;
    let (width, height) = {
        let info = reader.info();
        if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
            return Err(format!(
                "expected 8-bit RGBA, got {:?} at {:?} bits",
                info.color_type, info.bit_depth
            ));
        }
        info.size()
    };
    let Some(output_size) = reader.output_buffer_size() else {
        return Err("png frame: decoder reported no output buffer size".to_string());
    };
    let mut pixels = vec![0u8; output_size];
    reader
        .next_frame(&mut pixels)
        .map_err(|error| format!("png frame: {error}"))?;
    Ok(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &pixels,
    ))
}

/// Decode `bytes` and upload them as an egui texture, once per egui context.
/// The result — including a failure, as `None` — is kept in the context's own
/// temp data, so a new context loads the picture again and a broken picture
/// logs one `warn!` per context instead of retrying on every frame.
pub(crate) fn embedded_texture(
    ctx: &Context,
    name: &'static str,
    bytes: &'static [u8],
    options: TextureOptions,
) -> Option<TextureHandle> {
    let id = Id::unique(name);
    // Read the cache first: `load_texture` inside the `data_mut` closure
    // would deadlock (it takes the same data lock).
    let cached: Option<Option<TextureHandle>> = ctx.data_mut(|d| d.get_temp::<Option<TextureHandle>>(id));
    if let Some(cached) = cached {
        return cached;
    }
    let texture = match decode_png(bytes) {
        Ok(image) => Some(ctx.load_texture(name, image, options)),
        Err(message) => {
            warn!("{name} could not be decoded ({message}); carrying on without the picture");
            None
        }
    };
    ctx.data_mut(|d| {
        d.insert_temp(id, texture.clone());
    });
    texture
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_cat_pngs_decode() {
        for cat in [Cat::Link, Cat::Emma] {
            let image = decode_png(cat.png()).unwrap_or_else(|error| panic!("{cat:?}: {error}"));
            assert_eq!(image.resolution(), [192, 192], "{cat:?} must be 192x192");
            assert_eq!(image.pixels().len(), 192 * 192, "{cat:?} pixel count");
        }
    }

    #[test]
    fn junk_bytes_give_none_and_do_not_panic() {
        let ctx = crate::egui_look::new_context();
        assert!(embedded_texture(&ctx, "test-junk-cat", b"not a png at all", TextureOptions::LINEAR).is_none());
        let cached = ctx.data_mut(|d| d.get_temp::<Option<TextureHandle>>(Id::unique("test-junk-cat")));
        assert!(matches!(cached, Some(None)), "the failure is kept, so it is logged once");
        // The failure is cached: a second call reads it and does not retry.
        assert!(embedded_texture(&ctx, "test-junk-cat", b"not a png at all", TextureOptions::LINEAR).is_none());
    }

    #[test]
    fn a_second_call_gives_the_same_texture() {
        let ctx = crate::egui_look::new_context();
        let first = Cat::Link.texture(&ctx).expect("the link picture must load");
        let second = Cat::Link.texture(&ctx).expect("the link picture must load");
        assert_eq!(first.id(), second.id(), "the texture must be loaded once per context");
    }
}
