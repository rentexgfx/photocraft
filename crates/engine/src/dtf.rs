//! Non-destructive DTF preflight and export. Each result belongs to one frozen document.
use std::sync::Arc;

use photocraft_algo::{
    dtf::{self, Report, Thresholds},
    resample::Resample,
};
use photocraft_doc::{Document, LayerContent};
use photocraft_raster::memory::{Reservation, try_reserve_operation};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{EngineError, Result, Session, jobs::JobCtx};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Settings {
    pub width_mm: f64,
    pub height_mm: f64,
    pub ppi: f64,
    pub detail_mm: f64,
    pub stroke_mm: f64,
    pub gap_mm: f64,
    pub low_alpha_percent: f64,
    pub lanczos: bool,
    pub clip_hdr: bool,
    pub trim: bool,
    pub padding_mm: f64,
    pub mirror: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            width_mm: 100.0,
            height_mm: 100.0,
            ppi: 300.0,
            detail_mm: 0.5,
            stroke_mm: 0.5,
            gap_mm: 0.5,
            low_alpha_percent: 2.5,
            lanczos: false,
            clip_hdr: false,
            trim: false,
            padding_mm: 0.0,
            mirror: false,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Output {
    pub size: [u32; 2],
    pub pixels_per_metre: u32,
}

impl Output {
    pub fn dimensions_mm(self) -> [f64; 2] {
        self.size.map(|value| f64::from(value) * 1000.0 / f64::from(self.pixels_per_metre))
    }
}

impl Settings {
    pub fn for_document(doc: &Document) -> Self {
        let ppi = document_ppi(doc).unwrap_or(300.0);
        Self { width_mm: f64::from(doc.size.width) * 25.4 / ppi, height_mm: f64::from(doc.size.height) * 25.4 / ppi, ..Self::default() }
    }

    pub fn resolve(self) -> Result<Output> {
        if !(1.0..=9600.0).contains(&self.ppi)
            || [self.detail_mm, self.stroke_mm, self.gap_mm, self.padding_mm].iter().any(|n| !(0.0..=2540.0).contains(n))
            || !(0.0..=100.0).contains(&self.low_alpha_percent)
        {
            return Err(other("Invalid DTF resolution or preflight thresholds"));
        }
        let pixels = [self.width_mm, self.height_mm].map(|mm| (mm * self.ppi / 25.4).round());
        if pixels.iter().any(|p| !(1.0..=300_000.0).contains(p)) {
            return Err(other("DTF width and height must produce a supported, non-empty raster"));
        }
        Ok(Output { size: pixels.map(|v| v as u32), pixels_per_metre: (self.ppi / 0.0254).round() as u32 })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceReport {
    pub pixel_size: [u32; 2],
    pub document_ppi: Option<f64>,
    pub minimum_raster_ppi: Option<f64>,
    pub unknown_raster_sources: usize,
    pub raster_layers: Vec<RasterLayerReport>,
    pub source_color: String,
    pub source_depth: String,
    pub embedded_icc: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RasterLayerReport {
    pub layer_id: u64,
    pub name: String,
    pub effective_ppi: Option<f64>,
}

pub struct Prepared {
    pub id: u64,
    pub output: Output,
    pub report: Report,
    settings: Settings,
    pub source: SourceReport,
    rgba: Vec<u8>,
    // The result can outlive the analysis job while the user inspects it.
    _reservation: Reservation,
}

impl Prepared {
    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn summary(&self) -> Value {
        let coverage = match (self.report.bounds, self.report.transparent) {
            (None, _) => "ERROR",
            (Some(_), 0) => "WARNING",
            _ => "PASS",
        };
        let resolution = self.source.minimum_raster_ppi.map_or("INFO", |ppi| if ppi + 0.5 < self.settings.ppi { "WARNING" } else { "PASS" });
        let profile = if self.source.embedded_icc { "PASS" } else { "INFO" };
        json!({
            "resultId": self.id, "output": self.output, "dimensionsMm": self.output.dimensions_mm(),
            "source": self.source, "report": self.report, "canExport": self.report.bounds.is_some(),
            "checks": { "coverage": coverage, "rasterResolution": resolution, "profile": profile, "spatial": if self.report.issues.is_empty() { "PASS" } else { "WARNING" } },
        })
    }
}

fn other(error: impl ToString) -> EngineError {
    EngineError::Other(error.to_string())
}

fn document_ppi(doc: &Document) -> Option<f64> {
    let ppi = f64::from(doc.resolution_dpi);
    (ppi.is_finite() && ppi > 0.0).then_some(ppi)
}

fn inspect_source(doc: &Document, output: Output) -> SourceReport {
    let pixel_size = [doc.size.width, doc.size.height];
    let [width_mm, height_mm] = output.dimensions_mm();
    let source_x = f64::from(doc.size.width) * 25.4 / width_mm;
    let source_y = f64::from(doc.size.height) * 25.4 / height_mm;
    let mut minimum_raster_ppi = None::<f64>;
    let mut unknown_raster_sources = 0;
    let mut raster_layers = Vec::new();
    let mut pending = vec![doc.layers.as_slice()];
    while let Some(layers) = pending.pop() {
        for layer in layers.iter().filter(|l| l.visible) {
            let effective = match &layer.content {
                LayerContent::Raster(_) => Some(source_x.min(source_y)),
                LayerContent::Text(text) if crate::canvas_geom::keeps_own_pixels(text) => {
                    unknown_raster_sources += 1;
                    None
                }
                LayerContent::Smart(smart) => {
                    // The transform's units are only meaningful if a raster source is known.
                    // Embedded PNG/JPEG are directly identifiable without loading an external link.
                    let known = match &smart.source {
                        photocraft_doc::SmartSource::Embedded { bytes, .. } => {
                            bytes.starts_with(b"\x89PNG\r\n\x1a\n") || bytes.starts_with(&[0xff, 0xd8, 0xff])
                        }
                        _ => false,
                    };
                    if known && smart.perspective.is_none() && smart.warp.is_none() {
                        let [a, b, c, d, _, _] = smart.transform.m;
                        let (a, b, c, d) = (a / source_x, b / source_y, c / source_x, d / source_y);
                        let stretch = ((a + d).hypot(c - b) + (a - d).hypot(c + b)) * 0.5;
                        if stretch.is_finite() && stretch > 0.0 {
                            Some(1.0 / stretch)
                        } else {
                            unknown_raster_sources += 1;
                            None
                        }
                    } else {
                        unknown_raster_sources += 1;
                        None
                    }
                }
                _ => None,
            };
            let uses_raster_samples = matches!(&layer.content, LayerContent::Raster(_) | LayerContent::Smart(_))
                || matches!(&layer.content, LayerContent::Text(text) if crate::canvas_geom::keeps_own_pixels(text));
            if uses_raster_samples {
                raster_layers.push(RasterLayerReport { layer_id: layer.id.0, name: layer.name.clone(), effective_ppi: effective });
            }
            if let Some(ppi) = effective {
                minimum_raster_ppi = Some(minimum_raster_ppi.map_or(ppi, |old| old.min(ppi)));
            }
            if let Some(children) = layer.children() {
                pending.push(children);
            }
        }
    }
    SourceReport {
        pixel_size,
        document_ppi: document_ppi(doc),
        minimum_raster_ppi,
        unknown_raster_sources,
        raster_layers,
        source_color: format!("{:?}", doc.mode),
        source_depth: format!("{:?}", doc.depth),
        embedded_icc: doc.icc_profile.is_some(),
    }
}

fn area_bytes(size: [u32; 2]) -> u64 {
    u64::from(size[0]) * u64::from(size[1]) * 4
}

fn shape_output(rgba: Vec<u8>, output: &mut Output, settings: Settings, ctx: &JobCtx) -> Result<Vec<u8>> {
    if !settings.trim && settings.padding_mm == 0.0 && !settings.mirror {
        return Ok(rgba);
    }
    let [width, height] = output.size;
    let mut bounds = [0, 0, width, height];
    if settings.trim {
        let mut visible = [width, height, 0, 0];
        for (y, row) in rgba.chunks_exact(width as usize * 4).enumerate() {
            ctx.check()?;
            for (x, _) in row.as_chunks::<4>().0.iter().enumerate().filter(|(_, p)| p[3] != 0) {
                visible[0] = visible[0].min(x as u32);
                visible[1] = visible[1].min(y as u32);
                visible[2] = visible[2].max(x as u32 + 1);
                visible[3] = visible[3].max(y as u32 + 1);
            }
        }
        if visible[2] > visible[0] {
            bounds = visible;
        }
    }
    let p = (settings.padding_mm * f64::from(output.pixels_per_metre) / 1000.0).round() as u32;
    let w = bounds[2] - bounds[0];
    let h = bounds[3] - bounds[1];
    let size = [w + 2 * p, h + 2 * p];
    let len = usize::try_from(area_bytes(size)).map_err(other)?;
    let mut shaped = Vec::new();
    shaped.try_reserve_exact(len).map_err(other)?;
    shaped.resize(len, 0);
    for y in 0..h {
        ctx.check()?;
        let source = ((bounds[1] + y) as usize * width as usize + bounds[0] as usize) * 4;
        let target = ((p + y) as usize * size[0] as usize + p as usize) * 4;
        let count = w as usize * 4;
        let from = &rgba[source..source + count];
        let to = &mut shaped[target..target + count];
        if settings.mirror {
            for (a, b) in to.as_chunks_mut::<4>().0.iter_mut().zip(from.as_chunks::<4>().0.iter().rev()) {
                a.copy_from_slice(b);
            }
        } else {
            to.copy_from_slice(from);
        }
    }
    output.size = size;
    Ok(shaped)
}

fn prepare(doc: &Document, settings: Settings, id: u64, ctx: &JobCtx) -> Result<Prepared> {
    let mut output = settings.resolve()?;
    let source = inspect_source(doc, output);
    let padding = (settings.padding_mm * f64::from(output.pixels_per_metre) / 1000.0).round() as u32;
    let max_size = output.size.map(|n| n + 2 * padding);
    if max_size.iter().any(|n| *n > 300_000) {
        return Err(other("DTF padding makes the output too large"));
    }
    let shaped = settings.trim || settings.padding_mm != 0.0 || settings.mirror;
    let working_raster = if shaped { area_bytes(output.size) } else { 0 };
    let bands_and_analysis = (u64::from(output.size[0]) * 256 * 32).max(16 << 20);
    let mut reservation = try_reserve_operation(area_bytes(max_size) + working_raster + bands_and_analysis).map_err(other)?;
    let resized;
    let doc = if output.size == source.pixel_size {
        doc
    } else {
        ctx.progress(0.02, "Scaling snapshot");
        let mut copy = doc.clone();
        let [w, h] = output.size;
        let filter = if settings.lanczos { Resample::Lanczos } else { Resample::Bicubic };
        // Channels unrelated to the visible composite can be skipped, but the compositor still
        // needs the document channels in modes that use them as visible color.
        copy.selection = None;
        copy.quick_mask = None;
        ctx.stage(0.02, 0.35, "Scaling snapshot", |ctl| crate::image_cmds::resample_doc_dtf(&mut copy, w, h, filter, ctl))?;
        resized = copy;
        &resized
    };
    ctx.check()?;
    let pixels = ctx.stage(0.35, 0.68, "Rendering sRGB artwork", |ctl| photocraft_io::dtf_png::render(doc, settings.clip_hdr, ctl)).map_err(io_error)?;
    let rgba = shape_output(pixels, &mut output, settings, ctx)?;
    let thresholds = Thresholds {
        detail_mm: settings.detail_mm,
        stroke_mm: settings.stroke_mm,
        gap_mm: settings.gap_mm,
        low_alpha: (settings.low_alpha_percent * 2.55).round() as u8,
    };
    let report = ctx
        .stage(0.68, 1.0, "Measuring DTF artwork", |ctl| dtf::analyze(&rgba, output.size, output.pixels_per_metre, thresholds, ctl))
        .map_err(|e| if ctx.cancelled() { EngineError::Cancelled } else { other(e) })?;
    reservation.shrink_to(rgba.capacity() as u64);
    Ok(Prepared { id, output, report, settings, source, rgba, _reservation: reservation })
}

fn io_error(error: photocraft_io::IoError) -> EngineError {
    match error {
        photocraft_io::IoError::Cancelled => EngineError::Cancelled,
        other_error => other(other_error),
    }
}

pub fn prepared(session: &Session, id: u64) -> Option<Arc<Prepared>> {
    session.dtf_prepared.as_ref().filter(|p| p.id == id).cloned()
}

pub fn clear_prepared(session: &mut Session, id: u64) {
    if session.dtf_prepared.as_ref().is_some_and(|p| p.id == id) {
        session.dtf_prepared = None;
    }
}

fn next_result_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn analysis_job(session: &mut Session, doc: Arc<Document>, settings: Settings) -> Result<Value> {
    settings.resolve()?;
    let id = next_result_id();
    let source = doc.clone();
    crate::jobs::run(
        session,
        "DTF Preflight",
        false,
        move |ctx| {
            source.scratch_health().map_err(other)?;
            prepare(&source, settings, id, ctx)
        },
        install,
    )
}

fn install(session: &mut Session, prepared: Prepared) -> Result<Value> {
    if session.dtf_prepared.as_ref().is_some_and(|p| p.id > prepared.id) {
        return Err(other("A newer DTF preflight result is already available"));
    }
    let summary = prepared.summary();
    session.dtf_prepared = Some(Arc::new(prepared));
    Ok(summary)
}

/// UI jobs may analyze an earlier frozen document even after the active tab changed.
pub fn start_analysis(session: &mut Session, doc: Arc<Document>, settings: Settings) -> Result<crate::jobs::Started> {
    settings.resolve()?;
    let id = next_result_id();
    session.start_job(
        "dtf.analyze",
        json!({ "settings": settings }),
        "DTF Preflight",
        false,
        move |ctx| {
            doc.scratch_health().map_err(other)?;
            prepare(&doc, settings, id, ctx)
        },
        install,
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write(prepared: &Prepared, path: &std::path::Path, overwrite: bool, ctx: &JobCtx) -> Result<Value> {
    if prepared.report.bounds.is_none() {
        return Err(other("There is no visible artwork to export"));
    }
    if !path.extension().and_then(|s| s.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("png")) {
        return Err(other("Choose a .png file for the DTF export"));
    }
    let Output { size, pixels_per_metre } = prepared.output;
    let io = photocraft_format::atomic::atomic_write_verified(
        path,
        overwrite,
        &mut |writer| {
            ctx.stage(0.0, 0.65, "Encoding PNG", |ctl| photocraft_io::dtf_png::encode(writer, size, pixels_per_metre, prepared.rgba(), ctl))
                .map_err(std::io::Error::other)
        },
        &mut |staged| {
            let file = std::fs::File::open(staged)?;
            ctx.stage(0.65, 0.98, "Verifying PNG", |ctl| photocraft_io::dtf_png::verify(file, size, pixels_per_metre, prepared.rgba(), ctl))
                .map_err(std::io::Error::other)?;
            ctx.commit().map_err(std::io::Error::other)
        },
    );
    io.map_err(|e| if ctx.cancelled() { EngineError::Cancelled } else { other(e) })?;
    Ok(json!({"path": path.to_string_lossy(), "output": prepared.output, "validated": true}))
}
