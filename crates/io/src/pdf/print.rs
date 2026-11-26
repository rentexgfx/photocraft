//! Print delivery policy. PDF objects and serialization use the existing craft-pdf COS writer.

use std::{borrow::Cow, sync::Arc};

use craft_cms::{Builtin, ColorSpace, Intent, Profile, Transform};
use craft_pdf::cos::{Dict, Document as PdfDocument, ObjRef, Object, PdfString, SaveOptions, Stream};
use craft_pdf::write_raster::{ContentOp, DeviceColor, VectorContent};
use photocraft_color::{BlendMode, ColorMode, PixelFormat};
use photocraft_doc::{Document, Layer, LayerContent};
use photocraft_geom::Rect;
use photocraft_raster::Interrupt;

use super::{Marks, PrintImage, PrintPage, SelectionFont, shapes, text};
use crate::{ExportResult, IoError};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PdfStandard {
    #[default]
    None,
    X4,
}

/// Resolved, portable export settings; profiles are bytes, never ambient file paths.
#[derive(Clone, Debug, PartialEq)]
pub struct PdfOptions {
    pub standard: PdfStandard,
    pub color_mode: Option<ColorMode>,
    pub source_profile: Option<Arc<Vec<u8>>>,
    pub destination_profile: Option<Arc<Vec<u8>>>,
    pub output_profile: Option<Arc<Vec<u8>>>,
    pub transparency: bool,
    pub vectors: bool,
    /// Downsample only; physical dimensions and vector coordinates stay unchanged.
    pub raster_ppi: Option<f32>,
    pub intent: Intent,
    pub black_point_compensation: bool,
}

impl Default for PdfOptions {
    fn default() -> Self {
        Self {
            standard: PdfStandard::None,
            color_mode: None,
            source_profile: None,
            destination_profile: None,
            output_profile: None,
            transparency: true,
            vectors: true,
            raster_ppi: None,
            intent: Intent::RelativeColorimetric,
            black_point_compensation: true,
        }
    }
}

fn unsupported(message: impl Into<String>) -> IoError {
    IoError::Unsupported(message.into())
}

fn cancelled(ctl: &Interrupt) -> Result<(), IoError> {
    ctl.check().map_err(|_| IoError::Cancelled)
}

fn space(mode: ColorMode) -> Result<ColorSpace, IoError> {
    match mode {
        ColorMode::Rgb => Ok(ColorSpace::Rgb),
        ColorMode::Grayscale => Ok(ColorSpace::Gray),
        ColorMode::Cmyk => Ok(ColorSpace::Cmyk),
        _ => Err(unsupported("Print PDF supports RGB, CMYK and Grayscale; convert the document's mode first")),
    }
}

fn builtin(mode: ColorMode) -> Result<&'static Profile, IoError> {
    Ok(match space(mode)? {
        ColorSpace::Rgb => Builtin::Srgb.profile(),
        ColorSpace::Gray => Builtin::SGray.profile(),
        _ => Builtin::CoatedCmyk.profile(),
    })
}

fn profile(bytes: &[u8], mode: ColorMode) -> Result<Profile, IoError> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err(unsupported("PDF ICC profile exceeds 4 MiB"));
    }
    let parsed = Profile::parse(bytes).map_err(|e| unsupported(format!("PDF ICC profile: {e}")))?;
    if parsed.color_space != space(mode)? || !matches!(bytes.get(12..16), Some(b"mntr" | b"prtr" | b"scnr" | b"spac")) {
        return Err(unsupported("PDF ICC profile does not match the selected color mode or cannot describe PDF colors"));
    }
    if !matches!(bytes.get(8), Some(2 | 4)) {
        return Err(unsupported("PDF requires an ICC v2 or v4 profile"));
    }
    Ok(parsed)
}

/// Validate before rendering or writing, including combinations supplied by automation.
pub fn validate(doc: &Document, options: &PdfOptions) -> Result<(), IoError> {
    space(doc.mode)?;
    let mode = options.color_mode.unwrap_or(doc.mode);
    space(mode)?;
    if !doc.resolution_dpi.is_finite() || doc.resolution_dpi <= 0.0 {
        return Err(unsupported("PDF needs a finite, positive document resolution"));
    }
    if options.raster_ppi.is_some_and(|p| !p.is_finite() || !(1.0..=30_000.0).contains(&p)) {
        return Err(unsupported("PDF raster resolution must be between 1 and 30000 PPI"));
    }
    if doc.size.width == 0 || doc.size.height == 0 || doc.size.width > i32::MAX as u32 || doc.size.height > i32::MAX as u32 {
        return Err(unsupported("PDF needs non-zero document dimensions within the coordinate limit"));
    }
    if let Some(bytes) = options.source_profile.as_ref().or(doc.icc_profile.as_ref()) {
        profile(bytes, doc.mode)?;
    }
    if let Some(bytes) = &options.destination_profile {
        profile(bytes, mode)?;
    }
    if options.standard == PdfStandard::X4 {
        let bytes = options.output_profile.as_ref().ok_or_else(|| unsupported("PDF/X-4 requires the printer's ICC output profile"))?;
        if bytes.get(12..16) != Some(b"prtr") || !matches!(bytes.get(16..20), Some(b"CMYK" | b"GRAY")) {
            return Err(unsupported("PDF/X-4 output intent must be a CMYK or Gray printer profile"));
        }
        let output_mode = if bytes.get(16..20) == Some(b"GRAY") { ColorMode::Grayscale } else { ColorMode::Cmyk };
        profile(bytes, output_mode)?;
    }
    Ok(())
}

fn simple(layer: &Layer) -> bool {
    layer.opacity == 1.0
        && layer.fill_opacity == 1.0
        && !layer.clipped
        && layer.mask.is_none()
        && layer.vector_mask.is_none()
        && (!layer.effects.enabled || layer.effects.items.is_empty())
        && layer.excluded_channels == 0
        && layer.blend_if == Default::default()
        && layer.advanced == Default::default()
        && layer.video.is_none()
}

fn independent(layer: &Layer) -> bool {
    layer.blend == BlendMode::Normal
        && !layer.clipped
        && (!layer.effects.enabled || layer.effects.items.is_empty())
        && layer.excluded_channels == 0
        && layer.blend_if == Default::default()
        && layer.advanced == Default::default()
        && layer.video.is_none()
        && matches!(layer.content, LayerContent::Raster(_) | LayerContent::Shape(_) | LayerContent::Text(_) | LayerContent::Smart(_) | LayerContent::Fill(_))
}

fn normal_children(layers: &[Layer], depth: usize) -> bool {
    depth <= photocraft_doc::MAX_GROUP_DEPTH
        && layers.iter().all(|layer| {
            if !layer.visible {
                return true;
            }
            match &layer.content {
                LayerContent::Group(group) => {
                    simple(layer)
                        && matches!(layer.blend, BlendMode::Normal | BlendMode::PassThrough)
                        && group.artboard.is_none()
                        && group.frame_stroke.is_none()
                        && normal_children(&group.children, depth + 1)
                }
                _ => independent(layer),
            }
        })
}

fn push_paint_layers<'a>(layers: &'a [Layer], depth: usize, emit: bool, pending: &mut Vec<(&'a Layer, usize, bool, bool)>) {
    let mut clipped_above = false;
    for layer in layers.iter().rev() {
        pending.push((layer, depth, emit, clipped_above));
        if layer.visible {
            clipped_above = layer.clipped;
        }
    }
}

/// Removing a unit-opacity pass-through group, or an all-Normal group, preserves source-over order.
fn paint_document(doc: &Document) -> Result<Cow<'_, Document>, IoError> {
    let mut pending = Vec::new();
    push_paint_layers(&doc.layers, 0, true, &mut pending);
    let mut layers = Vec::new();
    let mut changed = false;
    while let Some((layer, depth, emit, clipped_above)) = pending.pop() {
        if depth > photocraft_doc::MAX_GROUP_DEPTH {
            return Err(unsupported("PDF layer nesting limit exceeded"));
        }
        let promote = emit
            // A clipped sibling uses the whole group's alpha, not just its last child's.
            && !clipped_above
            && layer.visible
            && simple(layer)
            && match &layer.content {
                LayerContent::Group(group) if group.artboard.is_none() && group.frame_stroke.is_none() && group.children.iter().all(|l| !l.clipped) => {
                    layer.blend == BlendMode::PassThrough || (layer.blend == BlendMode::Normal && normal_children(&group.children, depth + 1))
                }
                _ => false,
            };
        changed |= promote;
        if emit && !promote {
            layers.push(layer);
        }
        if let Some(children) = layer.children() {
            // Validate even opaque/hidden subtrees before cloning a recursive document model.
            push_paint_layers(children, depth + 1, promote, &mut pending);
        }
    }
    if !changed {
        return Ok(Cow::Borrowed(doc));
    }
    let mut snapshot = doc.clone();
    snapshot.layers = layers.into_iter().cloned().collect();
    Ok(Cow::Owned(snapshot))
}

/// Layers above the last backdrop-dependent operation can be emitted in their paint order.
fn vectors(doc: &Document, enabled: bool, mixed: bool) -> Vec<(photocraft_doc::LayerId, Vec<ContentOp>)> {
    let mut result = Vec::new();
    if !enabled {
        return result;
    }
    for layer in doc.layers.iter().rev().filter(|l| l.visible) {
        let ops = match &layer.content {
            LayerContent::Shape(shape) if simple(layer) && layer.blend == BlendMode::Normal => {
                shapes::shape_content(shape, doc.mode).map(|path| vec![ContentOp::Path(path)])
            }
            LayerContent::Text(text_layer) if simple(layer) && layer.blend == BlendMode::Normal => {
                text::prepare(text_layer, doc.mode, doc.resolution_dpi).and_then(|p| text::outline_ops(&p, doc.mode))
            }
            _ => None,
        };
        let Some(ops) = ops else {
            if mixed && independent(layer) {
                continue;
            }
            break;
        };
        result.push((layer.id, ops));
    }
    result
}

fn convert_color(color: &mut DeviceColor, transform: &Transform, mode: ColorMode) -> Result<(), IoError> {
    let input: Vec<f32> = match *color {
        DeviceColor::Gray(v) => vec![v as f32],
        DeviceColor::Rgb(v) => v.into_iter().map(|v| v as f32).collect(),
        DeviceColor::Cmyk(v) => v.into_iter().map(|v| v as f32).collect(),
    };
    let mut output = [0.0; 4];
    transform.eval(&input, &mut output).map_err(|e| unsupported(format!("PDF vector color conversion: {e}")))?;
    *color = match mode {
        ColorMode::Grayscale => DeviceColor::Gray(f64::from(output[0].clamp(0.0, 1.0))),
        ColorMode::Cmyk => DeviceColor::Cmyk(output.map(|v| f64::from(v.clamp(0.0, 1.0)))),
        _ => DeviceColor::Rgb([output[0], output[1], output[2]].map(|v| f64::from(v.clamp(0.0, 1.0)))),
    };
    Ok(())
}

struct PageData {
    mode: ColorMode,
    icc: Vec<u8>,
    page: PrintPage,
    content: String,
    transparency: bool,
    alpha: Option<Vec<u8>>,
    overlays: Vec<RasterData>,
}

struct RasterData {
    image: PrintImage,
    alpha: Option<Vec<u8>>,
}

struct PrintContext<'a> {
    options: &'a PdfOptions,
    colors: &'a Colors,
    ctl: &'a Interrupt<'a>,
    memory_limit: u64,
}

struct Colors {
    transform: Option<Transform>,
    mode: ColorMode,
    icc: Vec<u8>,
}

fn raster_rect(rect: Rect, doc: &Document, options: &PdfOptions) -> Rect {
    let scale = f64::from(options.raster_ppi.unwrap_or(doc.resolution_dpi).min(doc.resolution_dpi) / doc.resolution_dpi);
    Rect::new(
        (f64::from(rect.x0) * scale).floor() as i32,
        (f64::from(rect.y0) * scale).floor() as i32,
        (f64::from(rect.x1) * scale).ceil() as i32,
        (f64::from(rect.y1) * scale).ceil() as i32,
    )
}

fn raster_rows(rect: Rect) -> i32 {
    // Keep float working buffers bounded; a single very wide row is charged in admission.
    (262_144 / rect.width().max(1)).clamp(1, 64) as i32
}

fn image_memory(rect: Rect, colors: &Colors, options: &PdfOptions) -> u64 {
    // Retained samples, the shared writer's page copy, COS parsing and final serialization.
    let bytes = (colors.mode.color_channels() as u64) * 6 + if options.transparency { 4 } else { 0 };
    super::rect_pixels(rect).saturating_mul(bytes).saturating_add((colors.icc.len() as u64).saturating_mul(6))
}

fn check_memory(required: u64, limit: u64) -> Result<(), IoError> {
    if required > limit || required == u64::MAX {
        return Err(unsupported(format!(
            "PDF export needs an estimated {} MiB; the safe memory budget is {} MiB. Close other documents/apps, reduce document dimensions or export smaller artboard batches",
            required.saturating_add((1 << 20) - 1) >> 20,
            limit >> 20,
        )));
    }
    Ok(())
}

fn colors(doc: &Document, options: &PdfOptions) -> Result<Colors, IoError> {
    let mode = options.color_mode.unwrap_or(doc.mode);
    let source_bytes = options.source_profile.as_ref().or(doc.icc_profile.as_ref());
    let source = match source_bytes {
        Some(bytes) => profile(bytes, doc.mode)?,
        None => builtin(doc.mode)?.clone(),
    };
    let destination = match &options.destination_profile {
        Some(bytes) => profile(bytes, mode)?,
        None if mode == doc.mode => source.clone(),
        None => builtin(mode)?.clone(),
    };
    // Matching forward colors do not imply matching CMYK separation or total-ink limits.
    let transform = if source.same_bytes(&destination) {
        None
    } else {
        Some(
            Transform::new(&source, &destination, options.intent, options.black_point_compensation)
                .map_err(|e| unsupported(format!("PDF color conversion: {e}")))?,
        )
    };
    Ok(Colors { transform, mode, icc: destination.to_bytes().as_ref().clone() })
}

fn make_page(
    doc: &Document,
    rect: Rect,
    label: Option<String>,
    spots: bool,
    context: &PrintContext<'_>,
    warnings: &mut Vec<String>,
    budget: &mut u64,
) -> Result<PageData, IoError> {
    let painted = paint_document(doc)?;
    let doc = painted.as_ref();
    let (options, colors, ctl) = (context.options, context.colors, context.ctl);
    cancelled(ctl)?;
    let unit = 72.0 / f64::from(doc.resolution_dpi);
    let (pw, ph) = (f64::from(rect.width()) * unit, f64::from(rect.height()) * unit);
    if !pw.is_finite() || !ph.is_finite() || !(0.01..=14400.0).contains(&pw) || !(0.01..=14400.0).contains(&ph) {
        return Err(unsupported("PDF page dimensions must be between 0.01 pt and 200 inches; adjust document resolution"));
    }
    // Converting independent transparent runs can change their blend result. Composite
    // that prefix in source space first; opaque vectors above it can still remain paths.
    let kept = vectors(doc, options.vectors, options.transparency && colors.transform.is_none());
    let kept_ids: std::collections::HashSet<_> = kept.iter().map(|(id, _)| *id).collect();
    let cut = match kept.last() {
        Some((id, _)) => doc.layers.iter().position(|layer| layer.id == *id).ok_or_else(|| unsupported("PDF vector layer disappeared"))?,
        None => doc.layers.len(),
    };
    let mut backdrop = doc.clone();
    backdrop.layers.truncate(cut);
    let mut pending: Vec<_> = doc.layers.iter().map(|l| (l, true, 0usize)).collect();
    let mut fallback = Vec::new();
    while let Some((layer, parent_visible, depth)) = pending.pop() {
        if depth > photocraft_doc::MAX_GROUP_DEPTH {
            return Err(unsupported("PDF layer nesting limit exceeded"));
        }
        let visible = parent_visible && layer.visible;
        if visible
            && options.vectors
            && matches!(layer.content, LayerContent::Shape(_) | LayerContent::Text(_))
            && !kept_ids.contains(&layer.id)
            && fallback.len() < 32
        {
            fallback.push(layer.name.clone());
        }
        if let Some(children) = layer.children() {
            pending.extend(children.iter().map(|l| (l, visible, depth + 1)));
        }
    }
    if !fallback.is_empty() {
        warnings.push(format!(
            "PDF rasterized vector/text layers to preserve appearance (unsupported styling, font availability or permissions, masks/effects, group isolation or color/compositing dependencies): {}",
            fallback.join(", ")
        ));
    }
    let mut in_run = false;
    let mut runs = 0u64;
    for layer in doc.layers.iter().skip(cut).filter(|layer| layer.visible) {
        if kept_ids.contains(&layer.id) {
            in_run = false;
        } else if !in_run {
            runs = runs.saturating_add(1);
            in_run = true;
        }
    }
    *budget = budget.saturating_add(image_memory(raster_rect(rect, doc, options), colors, options).saturating_mul(runs));
    check_memory(*budget, context.memory_limit)?;
    let base = raster_data(&backdrop, rect, context)?;
    let mut content = String::new();
    let mut overlays = Vec::new();
    let mut run = Vec::new();
    let mut candidates = kept.into_iter().rev().peekable();
    for layer in doc.layers.iter().skip(cut).filter(|layer| layer.visible) {
        if candidates.peek().is_some_and(|(id, _)| *id == layer.id) {
            flush_raster_run(&mut run, &mut overlays, &mut content, doc, rect, context)?;
            let Some((_, ops)) = candidates.next() else {
                return Err(unsupported("PDF vector plan is incomplete"));
            };
            let mut operations = vec![ContentOp::Save, ContentOp::Concat([unit, 0.0, 0.0, -unit, -f64::from(rect.x0) * unit, f64::from(rect.y1) * unit])];
            for mut op in ops {
                if let ContentOp::Path(path) = &mut op
                    && let Some(transform) = &colors.transform
                {
                    if let Some((fill, _)) = &mut path.fill {
                        convert_color(fill, transform, colors.mode)?;
                    }
                    if let Some(stroke) = &mut path.stroke {
                        convert_color(&mut stroke.color, transform, colors.mode)?;
                    }
                }
                operations.push(op);
            }
            operations.push(ContentOp::Restore);
            content.push_str(
                &craft_pdf::write_raster::encode_vector_content(&VectorContent { operations }).ok_or_else(|| unsupported("Invalid PDF vector coordinates"))?,
            );
        } else {
            run.push(layer.clone());
        }
    }
    flush_raster_run(&mut run, &mut overlays, &mut content, doc, rect, context)?;
    Ok(PageData {
        mode: colors.mode,
        icc: colors.icc.clone(),
        page: PrintPage {
            paper: (pw, ph),
            image: Some(base.image),
            rect: (0.0, 0.0, pw, ph),
            marks: Marks::default(),
            description: None,
            label: None,
            page_label: label,
            plates: if spots { super::plates_of(doc, rect) } else { Vec::new() },
        },
        content,
        transparency: options.transparency,
        alpha: base.alpha,
        overlays,
    })
}

fn flush_raster_run(
    run: &mut Vec<Layer>,
    overlays: &mut Vec<RasterData>,
    content: &mut String,
    doc: &Document,
    rect: Rect,
    context: &PrintContext<'_>,
) -> Result<(), IoError> {
    if run.is_empty() {
        return Ok(());
    }
    let mut one = doc.clone();
    one.layers = std::mem::take(run);
    let image = raster_data(&one, rect, context)?;
    let unit = 72.0 / f64::from(doc.resolution_dpi);
    let (pw, ph) = (f64::from(rect.width()) * unit, f64::from(rect.height()) * unit);
    // Only a resource invocation is mapped here; COS owns object layout and serialization.
    content.push_str(&format!("q {pw} 0 0 {ph} 0 0 cm /Raster{} Do Q\n", overlays.len()));
    overlays.push(image);
    Ok(())
}

fn raster_data(doc: &Document, rect: Rect, context: &PrintContext<'_>) -> Result<RasterData, IoError> {
    let (options, colors, ctl) = (context.options, context.colors, context.ctl);
    let fmt = PixelFormat::new(doc.mode, doc.depth, true);
    let scale = f64::from(options.raster_ppi.unwrap_or(doc.resolution_dpi).min(doc.resolution_dpi) / doc.resolution_dpi);
    let resized = if scale < 1.0 {
        let source = photocraft_compose::composite_to_surface_with_interrupt(doc, rect, fmt, None, ctl).map_err(|_| IoError::Cancelled)?;
        Some(
            photocraft_algo::resample::resize_surface_with_interrupt(&source, scale, scale, photocraft_algo::resample::Resample::BicubicSharper, ctl)
                .map_err(|_| IoError::Cancelled)?,
        )
    } else {
        None
    };
    let sample_rect = raster_rect(rect, doc, options);
    let count = usize::try_from(super::rect_pixels(sample_rect)).map_err(|_| unsupported("PDF image is too large"))?;
    let channels = colors.mode.color_channels();
    let mut data = Vec::new();
    data.try_reserve_exact(count.saturating_mul(channels)).map_err(|_| unsupported("Not enough memory for the PDF image"))?;
    let mut alpha = Vec::new();
    if options.transparency {
        alpha.try_reserve_exact(count).map_err(|_| unsupported("Not enough memory for PDF transparency"))?;
    }
    let mut translucent = false;
    let mut y = sample_rect.y0;
    while y < sample_rect.y1 {
        cancelled(ctl)?;
        let end = y.saturating_add(raster_rows(sample_rect)).min(sample_rect.y1);
        let band = Rect::new(sample_rect.x0, y, sample_rect.x1, end);
        let rendered;
        let surface = match &resized {
            Some(surface) => surface,
            None => {
                rendered = photocraft_compose::composite_to_surface_with_interrupt(doc, band, fmt, None, ctl).map_err(|_| IoError::Cancelled)?;
                &rendered
            }
        };
        let pixels = surface.read_region(band);
        for (i, pixel) in pixels.chunks(fmt.channels()).enumerate() {
            if i % 65536 == 0 {
                cancelled(ctl)?;
            }
            let a = pixel.last().copied().unwrap_or(1.0).clamp(0.0, 1.0);
            let mut input = [0.0; 4];
            let source_channels = doc.mode.color_channels();
            for (to, from) in input.iter_mut().zip(pixel.iter().take(source_channels)) {
                let paper = if doc.mode == ColorMode::Cmyk { 0.0 } else { 1.0 };
                *to = if options.transparency { *from } else { from * a + paper * (1.0 - a) };
            }
            let mut converted = [0.0; 4];
            if let Some(transform) = &colors.transform {
                transform
                    .eval(input.get(..source_channels).ok_or_else(|| unsupported("Incomplete PDF pixel"))?, &mut converted)
                    .map_err(|e| unsupported(format!("PDF color conversion: {e}")))?;
            } else {
                for (to, from) in converted.iter_mut().zip(input.iter().take(channels)) {
                    *to = *from;
                }
            }
            for value in converted.iter().take(channels) {
                let paper = if colors.mode == ColorMode::Cmyk { 0.0 } else { 1.0 };
                // A fully transparent source leaves physical paper, even if an ICC LUT gives
                // its nominal white a small ink tint. Other colors retain the profile's result.
                let value = if !options.transparency && a == 0.0 { paper } else { *value };
                data.push((value.clamp(0.0, 1.0) * 255.0).round() as u8);
            }
            if options.transparency {
                let value = (a * 255.0).round() as u8;
                translucent |= value < 255;
                alpha.push(value);
            }
        }
        y = end;
    }
    Ok(RasterData {
        image: PrintImage { width: sample_rect.width(), height: sample_rect.height(), channels, data, icc: Some(colors.icc.clone()) },
        alpha: translucent.then_some(alpha),
    })
}

/// Export a document snapshot; no profile, layer, history or save identity is changed.
pub fn export(doc: &Document, options: &PdfOptions, spots: bool, xmp: Option<&str>, ctl: &Interrupt) -> Result<ExportResult, IoError> {
    // Preserve the existing plates-only workflow for a single Multichannel document.
    if doc.mode == ColorMode::Multichannel {
        if options.standard != PdfStandard::None || options.color_mode.is_some() || options.destination_profile.is_some() {
            return Err(unsupported("Convert a Multichannel document to RGB, Gray or CMYK before choosing print color settings"));
        }
        return super::export_with(doc, spots, xmp, ctl);
    }
    export_documents(&[(doc, options, xmp)], spots, ctl)
}

/// Ordered documents become consecutive page groups, with each page's own ICC color space.
/// Settings must share one PDF standard and output intent; source/destination profiles may differ.
pub fn export_documents(documents: &[(&Document, &PdfOptions, Option<&str>)], spots: bool, ctl: &Interrupt) -> Result<ExportResult, IoError> {
    export_documents_scoped(documents, spots, ctl, |_| ())
}

/// Enter the caller's stored-path scope while rendering each source document.
pub fn export_documents_scoped<G>(
    documents: &[(&Document, &PdfOptions, Option<&str>)],
    spots: bool,
    ctl: &Interrupt,
    enter: impl Fn(usize) -> G,
) -> Result<ExportResult, IoError> {
    let (first, options, source_xmp) = documents.first().copied().ok_or_else(|| unsupported("Select at least one document"))?;
    let memory_limit = crate::memory::resolve_budget(crate::memory::MemorySnapshot::current(), None).soft_limit;
    let mut pages = Vec::new();
    let mut warnings = Vec::new();
    let mut retained = 0u64;
    for (index, &(doc, choice, _)) in documents.iter().enumerate() {
        let _scope = enter(index);
        cancelled(ctl)?;
        if choice.standard != options.standard || choice.output_profile != options.output_profile {
            return Err(unsupported("Combined PDF pages must share one standard and printer output profile"));
        }
        let (mut group, notices, estimate) = document_pages(doc, choice, spots, memory_limit.saturating_sub(retained), ctl).map_err(|e| match e {
            IoError::Cancelled => IoError::Cancelled,
            other => unsupported(format!("{}: {other}", doc.name)),
        })?;
        retained = retained.saturating_add(estimate);
        check_memory(retained, memory_limit)?;
        for notice in notices {
            warnings.push(if documents.len() == 1 { notice } else { format!("{}: {notice}", doc.name) });
        }
        pages.append(&mut group);
    }
    let plates = pages.first().map(|p| p.page.plates.as_slice()).unwrap_or_default();
    let xmp = craft_pdf::write_raster::xmp_with_spot_plates(source_xmp, plates);
    let models: Vec<_> = pages.iter().map(|p| p.page.clone()).collect();
    let contents: Vec<_> = pages.iter().map(|p| p.content.clone()).collect();
    cancelled(ctl)?;
    let bytes = craft_pdf::write_raster::write_pages(&models, &contents, &SelectionFont::default(), xmp.as_deref());
    drop(models);
    drop(contents);
    let bytes = finish(bytes, &pages, options, &first.name, xmp.as_deref(), ctl)?;
    if options.standard == PdfStandard::X4 {
        warnings.push("PDF/X-4 export requires independent preflight before production printing".into());
    }
    Ok(ExportResult { bytes, warnings })
}

fn document_pages(doc: &Document, options: &PdfOptions, spots: bool, memory_limit: u64, ctl: &Interrupt) -> Result<(Vec<PageData>, Vec<String>, u64), IoError> {
    validate(doc, options)?;
    if options.standard == PdfStandard::X4
        && spots
        && doc.channels.iter().any(|ch| ch.spot.is_some())
        && options.output_profile.as_ref().is_some_and(|p| p.get(16..20) == Some(b"GRAY"))
    {
        return Err(unsupported("PDF/X-4 spot plates use CMYK alternates; choose a CMYK printer output profile or omit spot plates"));
    }
    let colors = colors(doc, options)?;
    let mut warnings = vec!["PDF is a delivery copy; editable PhotoCraft layers are not preserved".into()];
    if !doc.metadata.text.is_empty() {
        warnings.push("Free-form text metadata is not supported by PDF and was omitted".into());
    }
    if doc.icc_profile.is_none() {
        warnings.push("PDF source was untagged; the working color profile was assumed".into());
    }
    if doc.resolution_dpi < 300.0 || options.raster_ppi.is_some_and(|p| p < 300.0) {
        warnings.push("PDF raster resolution is below 300 PPI; check the printer's requirements".into());
    }
    if !options.transparency {
        warnings.push("PDF transparency was composited over white paper".into());
    }
    let artboards = doc.artboards();
    let rects: Vec<_> = if artboards.is_empty() { vec![doc.bounds()] } else { artboards.iter().map(|(_, _, a)| a.rect).collect() };
    let plates = if spots { super::plate_channels(doc).count() as u64 } else { 0 };
    let retained = rects.iter().fold(0u64, |sum, rect| {
        sum.saturating_add(image_memory(raster_rect(*rect, doc, options), &colors, options))
            .saturating_add(super::rect_pixels(*rect).saturating_mul(plates).saturating_mul(6))
    });
    let temporary = rects
        .iter()
        .map(|rect| {
            let pixels = if options.raster_ppi.is_some_and(|ppi| ppi < doc.resolution_dpi) {
                // shortcut: bicubic downsampling retains the source surface; tile it when giant downsampled pages must fit.
                super::rect_pixels(*rect)
            } else {
                u64::from(rect.width()).saturating_mul(u64::from(rect.height().min(raster_rows(*rect) as u32)))
            };
            pixels.saturating_mul(64)
        })
        .max()
        .unwrap_or(0);
    let mut estimate = retained.saturating_add(temporary).saturating_add(32 << 20);
    check_memory(estimate, memory_limit)?;
    let mut pages = Vec::new();
    let context = PrintContext { options, colors: &colors, ctl, memory_limit };
    if artboards.is_empty() {
        pages.push(make_page(doc, doc.bounds(), None, spots, &context, &mut warnings, &mut estimate)?);
    } else {
        for (id, name, artboard) in artboards {
            cancelled(ctl)?;
            if artboard.rect.width() == 0 || artboard.rect.height() == 0 {
                continue;
            }
            let mut one = doc.clone();
            let mut layer = doc.layer(id).cloned().ok_or_else(|| unsupported("PDF artboard was not found"))?;
            layer.visible = true;
            one.layers = vec![layer];
            // Retain the artboard's background, then paint its children in their original
            // order. The PDF page clips every emitted image/path to this artboard's rectangle.
            if let Some(group) = one.layers.first().filter(|l| simple(l) && matches!(l.blend, BlendMode::Normal | BlendMode::PassThrough))
                && let LayerContent::Group(g) = &group.content
                && g.frame_stroke.is_none()
            {
                let children = g.children.clone();
                if let Some(base) = one.layers.first_mut().and_then(Layer::children_mut) {
                    base.clear();
                }
                one.layers.extend(children);
            }
            pages.push(make_page(&one, artboard.rect, Some(name.to_string()), spots, &context, &mut warnings, &mut estimate)?);
        }
    }
    if pages.is_empty() {
        return Err(unsupported("PDF artboards have no area"));
    }
    if !spots && doc.channels.iter().any(|c| c.spot.is_some()) {
        warnings.push("PDF spot channels were omitted".into());
    }
    Ok((pages, warnings, estimate))
}

fn dictionary(pdf: &PdfDocument, reference: ObjRef) -> Result<Dict, IoError> {
    pdf.get(reference).as_dict().cloned().ok_or_else(|| unsupported("PDF writer returned an incomplete dictionary"))
}

fn cos_error(error: craft_pdf::cos::CosError) -> IoError {
    unsupported(format!("PDF serialization: {error}"))
}

fn image_dictionary(image: &PrintImage) -> Dict {
    let mut dict = Dict::new();
    dict.set(b"Type".to_vec(), Object::name("XObject"));
    dict.set(b"Subtype".to_vec(), Object::name("Image"));
    dict.set(b"Width".to_vec(), i64::from(image.width));
    dict.set(b"Height".to_vec(), i64::from(image.height));
    dict.set(b"BitsPerComponent".to_vec(), 8);
    dict
}

fn remove_paper_fill(pdf: &mut PdfDocument, page: &Dict, (width, height): (f64, f64)) -> Result<(), IoError> {
    let reference = page.reference(b"Contents").ok_or_else(|| unsupported("PDF page contents missing"))?;
    let object = pdf.get(reference);
    let Object::Stream(stream) = object.as_ref() else {
        return Err(unsupported("PDF page contents are not a stream"));
    };
    let content = stream.decoded_strict().map_err(cos_error)?;
    // The pinned writer always starts its generated stream with a white paper fill.
    // Match only that prefix so white marks in the artwork survive.
    let paper = format!("q 1 g 0 0 {width:.2} {height:.2} re f Q\n");
    let artwork = content.strip_prefix(paper.as_bytes()).ok_or_else(|| unsupported("Unexpected PDF paper fill; cannot preserve transparency"))?;
    pdf.set(reference, Stream::flate(Dict::new(), artwork));
    Ok(())
}

fn finish(bytes: Vec<u8>, pages: &[PageData], options: &PdfOptions, title: &str, source_xmp: Option<&str>, ctl: &Interrupt) -> Result<Vec<u8>, IoError> {
    let mut hash = blake3::Hasher::new();
    hash.update(&bytes);
    hash.update(title.as_bytes());
    for page in pages {
        hash.update(&[u8::from(page.transparency)]);
        if let Some(alpha) = &page.alpha {
            hash.update(alpha);
        }
        for overlay in &page.overlays {
            hash.update(&overlay.image.data);
            if let Some(alpha) = &overlay.alpha {
                hash.update(alpha);
            }
        }
    }
    if let Some(output) = &options.output_profile {
        hash.update(output);
    }
    let mut identifier = String::from("uuid:");
    for (index, ch) in hash.finalize().to_hex().chars().take(32).enumerate() {
        if matches!(index, 8 | 12 | 16 | 20) {
            identifier.push('-');
        }
        identifier.push(ch);
    }
    let mut pdf = PdfDocument::open(Arc::new(bytes)).map_err(cos_error)?;
    let root = pdf.root().ok_or_else(|| unsupported("PDF catalog missing"))?;
    let mut catalog = dictionary(&pdf, root)?;
    let tree = catalog.reference(b"Pages").ok_or_else(|| unsupported("PDF pages missing"))?;
    let kids = dictionary(&pdf, tree)?.get(b"Kids").and_then(Object::as_array).cloned().ok_or_else(|| unsupported("PDF page list missing"))?;
    for (kid, source) in kids.iter().zip(pages) {
        cancelled(ctl)?;
        let mut icc_dict = Dict::new();
        icc_dict.set(b"N".to_vec(), source.mode.color_channels() as i64);
        let icc = pdf.add(Stream::flate(icc_dict, &source.icc));
        let color_space = Object::Array(vec![Object::name("ICCBased"), Object::Ref(icc)]);
        let reference = kid.as_ref().ok_or_else(|| unsupported("PDF page reference missing"))?;
        let mut page = dictionary(&pdf, reference)?;
        if source.transparency {
            remove_paper_fill(&mut pdf, &page, source.page.paper)?;
        }
        let mut resources = page.get(b"Resources").and_then(|r| pdf.dict(r)).ok_or_else(|| unsupported("PDF resources missing"))?;
        let mut defaults = resources.get(b"ColorSpace").and_then(|o| pdf.dict(o)).unwrap_or_default();
        defaults.set(
            match source.mode {
                ColorMode::Rgb => b"DefaultRGB".to_vec(),
                ColorMode::Cmyk => b"DefaultCMYK".to_vec(),
                _ => b"DefaultGray".to_vec(),
            },
            color_space.clone(),
        );
        resources.set(b"ColorSpace".to_vec(), defaults);
        // All print text is outlines. Drop the legacy writer's unused Helvetica/selection
        // resources: an unembedded font resource invalidates PDF/X even when never painted.
        resources.remove(b"Font");
        if let Some(alpha) = &source.alpha {
            let image_ref = resources
                .get(b"XObject")
                .and_then(|o| pdf.dict(o))
                .and_then(|d| d.reference(b"Im0"))
                .ok_or_else(|| unsupported("PDF raster resource missing"))?;
            let mut image = pdf.get(image_ref).as_ref().clone();
            let mut mask = Dict::new();
            mask.set(b"Type".to_vec(), Object::name("XObject"));
            mask.set(b"Subtype".to_vec(), Object::name("Image"));
            if let Some(image) = &source.page.image {
                mask.set(b"Width".to_vec(), i64::from(image.width));
                mask.set(b"Height".to_vec(), i64::from(image.height));
            }
            mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
            mask.set(b"BitsPerComponent".to_vec(), 8);
            let mask = pdf.add(Stream::flate(mask, alpha));
            image.as_dict_mut().ok_or_else(|| unsupported("PDF image dictionary missing"))?.set(b"SMask".to_vec(), mask);
            pdf.set(image_ref, image);
        }
        if !source.overlays.is_empty() {
            let mut xobjects = resources.get(b"XObject").and_then(|o| pdf.dict(o)).ok_or_else(|| unsupported("PDF image resources missing"))?;
            for (index, overlay) in source.overlays.iter().enumerate() {
                cancelled(ctl)?;
                let mut image = image_dictionary(&overlay.image);
                image.set(b"ColorSpace".to_vec(), color_space.clone());
                if let Some(alpha) = &overlay.alpha {
                    let mut mask = image_dictionary(&overlay.image);
                    mask.set(b"ColorSpace".to_vec(), Object::name("DeviceGray"));
                    image.set(b"SMask".to_vec(), pdf.add(Stream::flate(mask, alpha)));
                }
                xobjects.set(format!("Raster{index}").into_bytes(), pdf.add(Stream::flate(image, &overlay.image.data)));
            }
            resources.set(b"XObject".to_vec(), xobjects);
        }
        let mut group = Dict::new();
        group.set(b"Type".to_vec(), Object::name("Group"));
        group.set(b"S".to_vec(), Object::name("Transparency"));
        group.set(b"CS".to_vec(), color_space.clone());
        group.set(b"I".to_vec(), true);
        page.set(b"Group".to_vec(), group);
        page.set(b"Resources".to_vec(), resources);
        if options.standard == PdfStandard::X4 {
            let media = page.get(b"MediaBox").cloned().ok_or_else(|| unsupported("PDF page size missing"))?;
            page.set(b"TrimBox".to_vec(), media);
        }
        pdf.set(reference, page);
    }
    if options.standard == PdfStandard::X4 {
        pdf.set_version("1.6");
        let bytes = options.output_profile.as_ref().ok_or_else(|| unsupported("PDF/X-4 output profile missing"))?;
        let mut profile_dict = Dict::new();
        profile_dict.set(b"N".to_vec(), if bytes.get(16..20) == Some(b"GRAY") { 1 } else { 4 });
        let output = pdf.add(Stream::flate(profile_dict, bytes));
        let mut intent = Dict::new();
        intent.set(b"Type".to_vec(), Object::name("OutputIntent"));
        intent.set(b"S".to_vec(), Object::name("GTS_PDFX"));
        intent.set(b"OutputConditionIdentifier".to_vec(), PdfString::text("Custom"));
        intent.set(b"Info".to_vec(), PdfString::text("User-selected printing condition"));
        intent.set(b"DestOutputProfile".to_vec(), output);
        catalog.set(b"OutputIntents".to_vec(), Object::Array(vec![Object::Ref(pdf.add(intent))]));
        let title: String = title.chars().filter(|c| craft_xml::is_xml_char(*c)).collect();
        let seconds =
            web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).map_err(|_| unsupported("PDF export clock is before the Unix epoch"))?.as_secs();
        let date =
            i64::try_from(seconds).ok().and_then(|s| chrono::DateTime::from_timestamp(s, 0)).ok_or_else(|| unsupported("PDF export date is out of range"))?;
        let pdf_date = date.format("D:%Y%m%d%H%M%SZ").to_string();
        let xmp = xmp(&title, &date.to_rfc3339(), &identifier, source_xmp)?;
        let mut metadata = Dict::new();
        metadata.set(b"Type".to_vec(), Object::name("Metadata"));
        metadata.set(b"Subtype".to_vec(), Object::name("XML"));
        catalog.set(b"Metadata".to_vec(), pdf.add(Stream::from_raw(metadata, xmp.into_bytes())));
        let mut info = Dict::new();
        info.set(b"Title".to_vec(), PdfString::text(&title));
        info.set(b"Producer".to_vec(), PdfString::text("PhotoCraft"));
        info.set(b"CreationDate".to_vec(), PdfString::text(&pdf_date));
        info.set(b"ModDate".to_vec(), PdfString::text(&pdf_date));
        info.set(b"GTS_PDFXVersion".to_vec(), PdfString::text("PDF/X-4"));
        info.set(b"Trapped".to_vec(), Object::name("False"));
        let info = pdf.add(info);
        pdf.trailer_mut().set(b"Info".to_vec(), info);
    }
    pdf.set(root, catalog);
    cancelled(ctl)?;
    let bytes = craft_pdf::cos::write_full(&pdf, &SaveOptions { object_streams: false, ..Default::default() }).map_err(cos_error)?;
    cancelled(ctl)?;
    Ok(bytes)
}

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn xmp(title: &str, date: &str, identifier: &str, original: Option<&str>) -> Result<String, IoError> {
    use craft_xml::El;
    let description = El::new("rdf:Description")
        .with_attr("xmlns:rdf", RDF)
        .with_attr("rdf:about", "")
        .with_attr("xmlns:pdfxid", "http://www.npes.org/pdfx/ns/id/")
        .with_attr("pdfxid:GTS_PDFXVersion", "PDF/X-4")
        .with_attr("xmlns:pdf", "http://ns.adobe.com/pdf/1.3/")
        .with_attr("pdf:Producer", "PhotoCraft")
        .with_attr("pdf:Trapped", "False")
        .with_attr("xmlns:xmp", "http://ns.adobe.com/xap/1.0/")
        .with_attr("xmp:CreateDate", date)
        .with_attr("xmp:ModifyDate", date)
        .with_attr("xmlns:xmpMM", "http://ns.adobe.com/xap/1.0/mm/")
        .with_attr("xmpMM:DocumentID", identifier)
        .with_attr("xmpMM:InstanceID", identifier)
        .with_attr("xmpMM:VersionID", "1")
        .with_attr("xmpMM:RenditionClass", "proof:pdf")
        .with_attr("xmlns:dc", "http://purl.org/dc/elements/1.1/")
        .with_child(El::new("dc:title").with_child(El::new("rdf:Alt").with_child(El::new("rdf:li").with_attr("xml:lang", "x-default").with_text(title))));
    let mut tree = if let Some(original) = original {
        if original.len() > 4 * 1024 * 1024 {
            return Err(unsupported("PDF/X source XMP exceeds 4 MiB; export without document metadata"));
        }
        craft_xml::Options { strict: true, ..Default::default() }
            .parse(original.trim_start_matches('\u{feff}').as_bytes())
            .map_err(|e| unsupported(format!("PDF/X source XMP: {e}")))?
    } else {
        El::new("x:xmpmeta").with_attr("xmlns:x", "adobe:ns:meta/").with_child(El::new("rdf:RDF").with_attr("xmlns:rdf", RDF))
    };
    if !update_xmp(&mut tree, &std::collections::BTreeMap::new(), &description, 0)? {
        return Err(unsupported("PDF/X source metadata has no RDF element; export without document metadata"));
    }
    Ok(format!("<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n{}\n<?xpacket end=\"w\"?>", tree.to_xml()))
}

fn update_xmp(
    el: &mut craft_xml::El,
    inherited: &std::collections::BTreeMap<String, String>,
    description: &craft_xml::El,
    depth: usize,
) -> Result<bool, IoError> {
    if depth > 100 {
        return Err(unsupported("PDF/X source XMP is too deeply nested"));
    }
    let mut namespaces = inherited.clone();
    for (prefix, uri) in el.ns_decls() {
        namespaces.insert(prefix.to_string(), uri.to_string());
    }
    let expanded = |name: &str| {
        let (prefix, local) = name.split_once(':').unwrap_or(("", name));
        (namespaces.get(prefix).map(String::as_str).unwrap_or(""), local.to_string())
    };
    let authoritative = |name: &str| {
        let (uri, local) = expanded(name);
        match uri {
            "http://www.npes.org/pdfx/ns/id/" | "http://www.aiim.org/pdfa/ns/id/" => true,
            "http://ns.adobe.com/pdf/1.3/" => matches!(local.as_str(), "Producer" | "Trapped"),
            "http://purl.org/dc/elements/1.1/" => local == "title",
            "http://ns.adobe.com/xap/1.0/" => matches!(local.as_str(), "CreateDate" | "ModifyDate" | "MetadataDate"),
            "http://ns.adobe.com/xap/1.0/mm/" => matches!(local.as_str(), "DocumentID" | "InstanceID" | "VersionID" | "RenditionClass"),
            _ => false,
        }
    };
    el.attrs.retain(|(name, _)| !authoritative(name));
    el.children.retain(|node| !matches!(node, craft_xml::Node::El(child) if authoritative(&child.name)));
    let mut found = false;
    for node in &mut el.children {
        if let craft_xml::Node::El(child) = node {
            found |= update_xmp(child, &namespaces, description, depth + 1)?;
        }
    }
    if expanded(&el.name) == (RDF, "RDF".into()) {
        el.children.push(description.clone().into());
        found = true;
    }
    Ok(found)
}

#[cfg(test)]
mod tests;
