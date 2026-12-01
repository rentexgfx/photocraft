//! RGBA8 output and staged file verification for DTF.
use crate::IoError;
use craft_cms::{Builtin, ColorSpace, Intent, Profile, Transform};
use photocraft_codecs as codecs;
use photocraft_color::{ColorMode, SampleType};
use photocraft_doc::Document;
use photocraft_raster::Interrupt;

fn unsupported(reason: impl ToString) -> IoError {
    IoError::Unsupported(reason.to_string())
}

/// Composite straight RGBA at the document's current dimensions, then convert to sRGB.
pub fn render(doc: &Document, clip_hdr: bool, ctl: &Interrupt<'_>) -> Result<Vec<u8>, IoError> {
    let dst = Builtin::Srgb.profile();
    let (space, assumed) = match doc.mode {
        ColorMode::Rgb | ColorMode::Indexed => (ColorSpace::Rgb, Builtin::Srgb),
        ColorMode::Grayscale | ColorMode::Bitmap => (ColorSpace::Gray, Builtin::SGray),
        ColorMode::Cmyk => (ColorSpace::Cmyk, Builtin::CoatedCmyk),
        ColorMode::Lab => (ColorSpace::Lab, Builtin::LabD50),
        _ => return Err(unsupported("DTF export does not support this document color mode")),
    };
    let profile = doc.icc_profile.as_deref().map(|p| Profile::parse(p)).transpose().map_err(unsupported)?;
    let source = profile.as_ref().unwrap_or_else(|| assumed.profile());
    if source.color_space != space {
        return Err(unsupported("The embedded ICC profile does not match the document color mode"));
    }
    // The compositor already converts CMYK and Lab to RGB. Validate that an embedded CMYK
    // profile can actually be used, before the compositor can fall back to a different profile.
    let source = if doc.depth == SampleType::F32 && profile.is_none() {
        match space {
            ColorSpace::Rgb => Builtin::LinearSrgb.profile(),
            ColorSpace::Gray => craft_cms::builtin::linear_gray(),
            _ => source,
        }
    } else {
        source
    };
    let transform = if matches!(doc.mode, ColorMode::Cmyk | ColorMode::Lab) {
        Transform::new(source, dst, Intent::RelativeColorimetric, true).map_err(unsupported)?;
        // Lab is composited as CIELAB with D50. A different embedded Lab transform cannot
        // describe those composite samples without changing the compositor's Lab path.
        if doc.mode == ColorMode::Lab && !source.same_colors(Builtin::LabD50.profile()) {
            return Err(unsupported("DTF export requires the standard Lab D50 profile for Lab documents"));
        }
        None
    } else if source.same_colors(dst) {
        None
    } else {
        Some(Transform::new(source, dst, Intent::RelativeColorimetric, true).map_err(unsupported)?)
    };
    let (w, h) = (doc.size.width, doc.size.height);
    let count = (w as usize).checked_mul(h as usize).ok_or_else(|| unsupported("DTF canvas is too large"))?;
    let mut out = crate::flat::try_buffer(count, 4)?;
    photocraft_compose::render_bands(doc, doc.bounds(), 32, |mut band| {
        ctl.check().map_err(|_| IoError::Cancelled)?;
        for pixel in &mut band.px {
            let alpha = pixel[3];
            if !alpha.is_finite() || pixel[..3].iter().any(|v| !v.is_finite()) {
                return Err(unsupported("The composite contains non-finite color or alpha"));
            }
            if quantize(alpha) == 0 {
                *pixel = [0.0; 4];
                continue;
            }
            if doc.depth == SampleType::F32 {
                let outside_sdr = pixel[..3].iter().any(|v| !(0.0..=1.0).contains(v));
                if outside_sdr && !clip_hdr {
                    return Err(unsupported("The composite exceeds SDR. Enable Clip HDR colors to export as 8-bit PNG."));
                }
                if clip_hdr {
                    for channel in &mut pixel[..3] {
                        *channel = channel.clamp(0.0, 1.0);
                    }
                }
            }
            if space == ColorSpace::Gray {
                pixel[0] = photocraft_color::convert::rgb_to_gray([pixel[0], pixel[1], pixel[2]]);
            }
        }
        if let Some(transform) = &transform {
            transform.apply(band.px.as_flattened_mut(), 4).map_err(unsupported)?;
        }
        for pixel in &band.px {
            let alpha = quantize(pixel[3]);
            let pixel = if alpha == 0 { [0; 4] } else { [quantize(pixel[0]), quantize(pixel[1]), quantize(pixel[2]), alpha] };
            out.extend_from_slice(&pixel);
        }
        ctl.progress(band.rect.y1 as f32 / h as f32);
        Ok(())
    })?;
    if out.len() != count * 4 {
        return Err(unsupported("The compositor did not render the complete DTF canvas"));
    }
    Ok(out)
}

fn quantize(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Encode exactly the supplied raster. The ICC profile and the pHYs chunk describe that raster.
pub fn encode(writer: impl std::io::Write, size: [u32; 2], ppm: u32, rgba: &[u8], ctl: &Interrupt<'_>) -> Result<(), IoError> {
    let [w, h] = size;
    let stride = (w as usize).checked_mul(4).filter(|n| *n > 0).ok_or_else(|| unsupported("Invalid DTF width"))?;
    if stride.checked_mul(h as usize) != Some(rgba.len()) || h == 0 || ppm == 0 {
        return Err(unsupported("Invalid DTF raster geometry"));
    }
    let mut img = codecs::Image::from_raw(w, 1, codecs::ChannelLayout::Rgba, codecs::SampleType::U8, vec![0; stride])?
        .with_icc(Some(Builtin::Srgb.profile().to_bytes().to_vec()));
    let dpi = (f64::from(ppm) * 0.0254) as f32;
    img.meta.dpi = Some((dpi, dpi));
    let options = codecs::EncodeOptions { embed_metadata: true, embed_icc: true, ..Default::default() };
    let mut png = codecs::PngRows::new(writer, &img, h, &options)?;
    for (index, band) in rgba.chunks(stride.saturating_mul(32)).enumerate() {
        ctl.check().map_err(|_| IoError::Cancelled)?;
        let rows = (band.len() / stride) as u32;
        let img = codecs::Image::from_raw(w, rows, codecs::ChannelLayout::Rgba, codecs::SampleType::U8, band.to_vec())?;
        png.push(&img)?;
        ctl.progress(((index * 32 + rows as usize) as f32) / h as f32);
    }
    png.finish()?;
    Ok(())
}

/// Decode from the actual staged file a row at a time, including the end of the PNG stream.
#[cfg(not(target_arch = "wasm32"))]
pub fn verify(file: std::fs::File, size: [u32; 2], ppm: u32, rgba: &[u8], ctl: &Interrupt<'_>) -> Result<(), IoError> {
    use png::{BitDepth, ColorType, Unit};
    let mut reader = png::Decoder::new(std::io::BufReader::new(file)).read_info().map_err(unsupported)?;
    let info = reader.info();
    let profile = Builtin::Srgb.profile().to_bytes();
    if [info.width, info.height] != size
        || info.color_type != ColorType::Rgba
        || info.bit_depth != BitDepth::Eight
        || info.interlaced
        || info.animation_control.is_some()
        || info.exif_metadata.is_some()
        || info.icc_profile.as_deref() != Some(profile.as_ref())
        || !info.pixel_dims.is_some_and(|d| d.unit == Unit::Meter && d.xppu == ppm && d.yppu == ppm)
    {
        return Err(unsupported("The saved DTF PNG has unexpected image metadata"));
    }
    let stride = (size[0] as usize).checked_mul(4).filter(|n| *n > 0).ok_or_else(|| unsupported("Invalid DTF width"))?;
    if stride.checked_mul(size[1] as usize) != Some(rgba.len()) {
        return Err(unsupported("Invalid DTF raster geometry"));
    }
    for (y, expected) in rgba.chunks_exact(stride).enumerate() {
        ctl.check().map_err(|_| IoError::Cancelled)?;
        if !reader.next_row().map_err(unsupported)?.is_some_and(|row| row.data() == expected) {
            return Err(unsupported(format!("The saved DTF PNG differs at row {}", y + 1)));
        }
        ctl.progress((y + 1) as f32 / size[1] as f32);
    }
    reader.finish().map_err(unsupported)?;
    Ok(())
}
