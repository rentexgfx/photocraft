//! The desktop DTF export dialog. Pixel work and verification run in engine jobs.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use egui::{Color32, Pos2, Rect, Vec2};
use photocraft_algo::dtf::{Category, Issue};
use photocraft_doc::Document;
use photocraft_engine::{
    dtf::{self, Prepared, Settings},
    jobs::{JobId, Started},
};
use serde_json::{Value, json};

use crate::{PhotocraftApp, i18n::t, state::DialogKind};

const PRESET_KEY: &str = "file.export.dtfPrintReady";

#[derive(serde::Deserialize, serde::Serialize)]
struct CustomPreset {
    version: u8,
    settings: Settings,
}

fn custom_preset(app: &PhotocraftApp) -> Option<Settings> {
    let value = app.session.prefs().dialogs.get(PRESET_KEY)?;
    let preset: CustomPreset = serde_json::from_value(value.clone()).ok()?;
    (preset.version == 1 && preset.settings.resolve().is_ok()).then_some(preset.settings)
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Background {
    #[default]
    Checker,
    Black,
    White,
    Custom,
}

pub(crate) struct DtfDialog {
    id: u64,
    source: Arc<Document>,
    initial: Settings,
    settings: Settings,
    prepared: Option<Arc<Prepared>>,
    job: Option<JobId>,
    review_after: Option<Instant>,
    exporting: bool,
    destination: Option<(String, u64)>,
    error: Option<String>,
    saved: bool,
    unit: usize,
    lock_ratio: bool,
    background: Background,
    custom: Color32,
    category: Option<Category>,
    show_issues: bool,
    focus: Option<[u32; 4]>,
    actual_pixels: bool,
    zoom: f32,
    offset: Vec2,
    texture: Option<egui::TextureHandle>,
    sampled: Option<(RectKey, u64)>,
}

#[derive(Clone, Copy, PartialEq)]
struct RectKey {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
    step: u32,
}

pub(crate) fn open(app: &mut PhotocraftApp) -> Result<u64, String> {
    if let Some(dialog) = &app.dtf_dialog {
        return Ok(dialog.id);
    }
    let source = app.session.active().ok_or("No document open")?.doc.clone();
    let settings = Settings::for_document(&source);
    let id = app.ui.open_dialog(DialogKind::Command, serde_json::Map::from_iter([("__dtf".into(), json!(true)), ("__label".into(), json!("DTF Print Ready"))]));
    let mut state = DtfDialog {
        id,
        source,
        initial: settings,
        settings,
        prepared: None,
        job: None,
        review_after: None,
        exporting: false,
        destination: None,
        error: None,
        saved: false,
        unit: 0,
        lock_ratio: true,
        background: Background::Checker,
        custom: Color32::from_gray(96),
        category: None,
        show_issues: true,
        focus: None,
        actual_pixels: false,
        zoom: 1.0,
        offset: Vec2::ZERO,
        texture: None,
        sampled: None,
    };
    state.analyze(app);
    app.dtf_dialog = Some(state);
    Ok(id)
}

pub(crate) fn close_if_removed(app: &mut PhotocraftApp) {
    if app.dtf_dialog.as_ref().is_some_and(|state| !app.ui.dialogs.iter().any(|d| d.id == state.id))
        && let Some(mut state) = app.dtf_dialog.take()
    {
        state.cancel(app);
    }
}

pub(crate) fn show(app: &mut PhotocraftApp, ctx: &egui::Context, interactive: bool) {
    let Some(mut state) = app.dtf_dialog.take() else { return };
    state.poll(app, ctx);
    if let Some(when) = state.review_after {
        if let Some(delay) = when.checked_duration_since(Instant::now()) {
            ctx.request_repaint_after(delay);
        } else {
            state.analyze(app);
        }
    }
    let mut action = dialog_contents(app, ctx, &mut state);
    if !interactive {
        action = None;
    }
    match action {
        Some(Action::KeepExisting) => state.destination = None,
        Some(Action::Replace) => {
            if let Some((path, prepared)) = state.destination.take()
                && let Err(error) = state.export(app, path, prepared, true)
            {
                state.error = Some(error);
            }
        }
        Some(Action::Close) if state.job.is_some() => {
            if let Some(id) = state.job {
                app.session.cancel_job(id);
            }
        }
        Some(Action::Close) => {
            app.ui.close_dialog(state.id);
            state.cancel(app);
            return;
        }
        Some(Action::Reset) => {
            state.settings = state.initial;
            state.lock_ratio = true;
            state.analyze(app);
        }
        Some(Action::Refresh) => {
            if let Some(doc) = app.session.documents().iter().find(|d| d.doc.id == state.source.id) {
                state.source = doc.doc.clone();
                state.initial = Settings::for_document(&state.source);
                state.analyze(app);
            }
        }
        Some(Action::LoadPreset) => {
            if let Some(settings) = custom_preset(app) {
                state.settings = settings;
                state.lock_ratio = false;
                state.analyze(app);
            }
        }
        Some(Action::SavePreset) => {
            let settings = state.settings;
            let value = json!(CustomPreset { version: 1, settings });
            app.session.prefs.edit(|prefs| {
                prefs.dialogs.insert(PRESET_KEY.into(), value);
            });
        }
        Some(Action::Analyze) => state.analyze(app),
        Some(Action::Export) => {
            app.dtf_dialog = Some(state);
            if let Err(error) = pick_destination(app)
                && let Some(state) = app.dtf_dialog.as_mut()
            {
                state.error = Some(error);
            }
            return;
        }
        None => {}
    }
    app.dtf_dialog = Some(state);
}

fn dialog_contents(app: &mut PhotocraftApp, ctx: &egui::Context, state: &mut DtfDialog) -> Option<Action> {
    let available = ctx.content_rect().size();
    let changed_source = app.session.documents().iter().find(|d| d.doc.id == state.source.id).is_some_and(|d| !Arc::ptr_eq(&d.doc, &state.source));
    let busy = state.job.is_some() || app.file_dialog.is_some() || state.destination.is_some();
    let mut action = None;
    let custom = custom_preset(app).is_some();
    let checker = app.session.prefs().transparency_and_gamut.colors().map(|[r, g, b]| Color32::from_rgb(r, g, b));
    let modal = egui::Modal::new(egui::Id::unique(("dtf-print-ready", state.id))).show(ctx, |ui| {
        ui.set_width((available.x - 48.0).clamp(250.0, 980.0));
        ui.heading(t("DTF Print Ready"));
        if changed_source {
            ui.horizontal_wrapped(|ui| {
                ui.label(t("The document changed after this snapshot was captured."));
                if ui.add_enabled(!busy, egui::Button::new(t("Refresh Snapshot"))).clicked() {
                    action = Some(Action::Refresh);
                }
            });
        }
        ui.separator();
        let previous = state.settings;
        let height = (available.y - 190.0).clamp(150.0, 610.0);
        if available.x >= 650.0 {
            ui.columns(2, |columns| {
                if let [left, right] = columns {
                    state.preview(left, height, checker);
                    egui::ScrollArea::vertical().id_salt("dtf-settings").max_height(height).show(right, |ui| {
                        ui.add_enabled_ui(!busy, |ui| state.controls(ui));
                        state.issues(ui);
                    });
                }
            });
        } else {
            egui::ScrollArea::vertical().max_height(height).show(ui, |ui| {
                state.preview(ui, (height * 0.66).max(120.0), checker);
                ui.add_enabled_ui(!busy, |ui| state.controls(ui));
                state.issues(ui);
            });
        }
        if previous != state.settings {
            state.release(app);
            state.review_after = Some(Instant::now() + Duration::from_millis(350));
            ctx.request_repaint_after(Duration::from_millis(350));
        }
        ui.separator();
        dialog_footer(app, ui, state, busy, custom, &mut action);
    });
    if action.is_none() && modal.should_close() && app.file_dialog.is_none() {
        action = Some(Action::Close);
    }
    action
}

fn dialog_footer(app: &PhotocraftApp, ui: &mut egui::Ui, state: &DtfDialog, busy: bool, custom: bool, action: &mut Option<Action>) {
    if let Some(info) = state.job.and_then(|id| app.session.job(id)) {
        ui.add(egui::ProgressBar::new(info.progress).text(info.message));
    } else if let Some(error) = &state.error {
        ui.colored_label(ui.visuals().error_fg_color, error);
    } else if state.saved {
        ui.label(t("DTF PNG saved and verified"));
    } else if let Some(prepared) = &state.prepared {
        let [w, h] = prepared.output.dimensions_mm();
        let [px, py] = prepared.output.size;
        ui.label(format!("{w:.2} × {h:.2} mm · {px} × {py} px · RGBA8 · sRGB"));
    }
    if let Some((path, _)) = &state.destination {
        let file = std::path::Path::new(path).file_name().and_then(|leaf| leaf.to_str()).unwrap_or(path);
        ui.label(format!("{} {file}", t("Replace existing PNG?")));
        ui.horizontal_wrapped(|ui| {
            if ui.button(t("Keep Existing")).clicked() {
                *action = Some(Action::KeepExisting);
            }
            if ui.button(t("Replace")).clicked() {
                *action = Some(Action::Replace);
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button(t(if state.job.is_some() { "Cancel Job" } else { "Cancel" })).clicked() {
            *action = Some(Action::Close);
        }
        if ui.add_enabled(!busy, egui::Button::new(t("Reset Settings"))).clicked() {
            *action = Some(Action::Reset);
        }
        if ui.add_enabled(!busy && custom, egui::Button::new(t("Load Custom Preset"))).clicked() {
            *action = Some(Action::LoadPreset);
        }
        if ui.add_enabled(!busy && state.settings.resolve().is_ok(), egui::Button::new(t("Save Custom Preset"))).clicked() {
            *action = Some(Action::SavePreset);
        }
        if ui.add_enabled(!busy, egui::Button::new(t("Analyze"))).clicked() {
            *action = Some(Action::Analyze);
        }
        let ready = state.prepared.as_ref().is_some_and(|p| p.report.bounds.is_some());
        if ui.add_enabled(ready && !busy, egui::Button::new(t("Export…"))).clicked() {
            *action = Some(Action::Export);
        }
    });
}

enum Action {
    Close,
    Reset,
    Refresh,
    Analyze,
    Export,
    LoadPreset,
    SavePreset,
    KeepExisting,
    Replace,
}

fn pick_destination(app: &mut PhotocraftApp) -> Result<(), String> {
    let state = app.dtf_dialog.as_ref().ok_or("DTF dialog closed")?;
    let prepared = state.prepared.as_ref().ok_or("Run DTF preflight first")?.id;
    let stem = std::path::Path::new(&state.source.name).file_stem().and_then(|s| s.to_str()).unwrap_or("Artwork");
    let dialog = state.id;
    app.pick_deferred_export(&format!("{stem}-DTF.png"), move |app, path| {
        if !app.dtf_dialog.as_ref().is_some_and(|s| s.id == dialog && s.prepared.as_ref().is_some_and(|p| p.id == prepared)) {
            return Err("The DTF result expired while choosing an output file".into());
        }
        let mut state = app.dtf_dialog.take().ok_or("DTF dialog closed")?;
        let result = if std::path::Path::new(&path).symlink_metadata().is_ok() {
            state.destination = Some((path, prepared));
            Ok(())
        } else {
            state.export(app, path, prepared, false)
        };
        app.dtf_dialog = Some(state);
        result?;
        Ok(Value::Null)
    })?;
    Ok(())
}

impl DtfDialog {
    fn export(&mut self, app: &mut PhotocraftApp, path: String, prepared: u64, overwrite: bool) -> Result<(), String> {
        let started = app.session.start("dtf.export", json!({ "path": path, "resultId": prepared, "overwrite": overwrite })).map_err(|e| e.to_string())?;
        self.exporting = true;
        self.error = None;
        self.saved = false;
        match started {
            Started::Job(job) => self.job = Some(job),
            Started::Done(_) => {
                self.exporting = false;
                self.saved = true;
                app.ui.status = t("DTF PNG saved and verified").into();
                app.ui.status_error = false;
            }
        }
        Ok(())
    }

    fn cancel(&mut self, app: &mut PhotocraftApp) {
        if let Some(job) = self.job.take() {
            app.session.cancel_job(job);
        }
        self.release(app);
    }

    fn release(&mut self, app: &mut PhotocraftApp) {
        if let Some(prepared) = self.prepared.take() {
            dtf::clear_prepared(&mut app.session, prepared.id);
        }
        self.sampled = None;
        self.texture = None;
        self.focus = None;
    }

    fn analyze(&mut self, app: &mut PhotocraftApp) {
        self.review_after = None;
        self.release(app);
        self.exporting = false;
        self.error = None;
        self.saved = false;
        match dtf::start_analysis(&mut app.session, self.source.clone(), self.settings) {
            Ok(Started::Job(id)) => self.job = Some(id),
            Ok(Started::Done(value)) => self.accept(app, &value),
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn accept(&mut self, app: &PhotocraftApp, value: &Value) {
        self.prepared = value.get("resultId").and_then(Value::as_u64).and_then(|id| dtf::prepared(&app.session, id));
        if self.prepared.is_none() {
            self.error = Some(t("Run DTF preflight again. This result expired.").into());
        }
    }

    fn poll(&mut self, app: &mut PhotocraftApp, ctx: &egui::Context) {
        let Some(id) = self.job else { return };
        let Some(info) = app.session.jobs_with_recent().into_iter().find(|info| info.id == id) else {
            self.job = None;
            self.error = Some(t("The DTF job result expired.").into());
            return;
        };
        if info.state == "running" {
            ctx.request_repaint_after(Duration::from_millis(40));
            return;
        }
        self.job = None;
        if let Some(value) = info.result {
            if self.exporting {
                self.saved = true;
                app.ui.status = t("DTF PNG saved and verified").into();
                app.ui.status_error = false;
                self.exporting = false;
            } else {
                self.accept(app, &value);
            }
        } else {
            self.error = info.error.or_else(|| Some(t("DTF job cancelled.").into()));
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        ui.strong(t("Print Size"));
        ui.horizontal(|ui| {
            let label = if self.settings == self.initial { t("Standard DTF") } else { t("Custom") };
            ui.label(label);
            let units = ["mm", "cm", "in"];
            craft_ui::ComboBox::from_id_salt("dtf-units").selected_text(units[self.unit]).show_ui(ui, |ui| {
                for (index, unit) in units.into_iter().enumerate() {
                    ui.selectable_value(&mut self.unit, index, unit);
                }
            });
        });
        let divisor = [1.0, 10.0, 25.4][self.unit];
        let mut w = self.settings.width_mm / divisor;
        let mut h = self.settings.height_mm / divisor;
        egui::Grid::new("dtf-size").num_columns(2).show(ui, |ui| {
            let aspect = f64::from(self.source.size.width) / f64::from(self.source.size.height.max(1));
            ui.label(t("Width"));
            if ui.add(egui::DragValue::new(&mut w).speed(0.1).range(0.001..=100_000.0)).changed() {
                self.settings.width_mm = w * divisor;
                if self.lock_ratio && aspect > 0.0 {
                    self.settings.height_mm = self.settings.width_mm / aspect;
                    h = self.settings.height_mm / divisor;
                }
            }
            ui.end_row();
            ui.label(t("Height"));
            if ui.add(egui::DragValue::new(&mut h).speed(0.1).range(0.001..=100_000.0)).changed() {
                self.settings.height_mm = h * divisor;
                if self.lock_ratio {
                    self.settings.width_mm = self.settings.height_mm * aspect;
                }
            }
            ui.end_row();
            ui.label(t("Resolution"));
            ui.add(egui::DragValue::new(&mut self.settings.ppi).speed(1.0).range(1.0..=9600.0).suffix(" PPI"));
            ui.end_row();
        });
        if ui.checkbox(&mut self.lock_ratio, t("Lock aspect ratio")).changed() && self.lock_ratio {
            self.settings.height_mm = self.settings.width_mm * f64::from(self.source.size.height) / f64::from(self.source.size.width.max(1));
        }
        craft_ui::ComboBox::from_id_salt("dtf-resample").selected_text(if self.settings.lanczos { t("Lanczos") } else { t("Bicubic") }).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.settings.lanczos, false, t("Bicubic"));
            ui.selectable_value(&mut self.settings.lanczos, true, t("Lanczos"));
        });
        ui.collapsing(t("Preflight Thresholds"), |ui| {
            egui::Grid::new("dtf-thresholds").show(ui, |ui| {
                threshold(ui, t("Minimum detail"), &mut self.settings.detail_mm, " mm");
                threshold(ui, t("Minimum stroke"), &mut self.settings.stroke_mm, " mm");
                threshold(ui, t("Minimum gap"), &mut self.settings.gap_mm, " mm");
                threshold(ui, t("Low alpha"), &mut self.settings.low_alpha_percent, "%");
            });
        });
        ui.collapsing(t("Export Options"), |ui| {
            ui.checkbox(&mut self.settings.trim, t("Trim transparent margins"));
            ui.checkbox(&mut self.settings.mirror, t("Mirror horizontally"));
            ui.checkbox(&mut self.settings.clip_hdr, t("Clip HDR colors for SDR PNG"));
            ui.horizontal(|ui| {
                ui.label(t("Transparent padding"));
                ui.add(egui::DragValue::new(&mut self.settings.padding_mm).speed(0.1).range(0.0..=2540.0).suffix(" mm"));
            });
        });
    }

    fn issues(&mut self, ui: &mut egui::Ui) {
        let Some(prepared) = &self.prepared else { return };
        ui.separator();
        ui.strong(t("Preflight"));
        let source = &prepared.source;
        let [w, h] = source.pixel_size;
        ui.label(format!("{w} × {h} px · {} · {}", source.source_color, source.source_depth));
        ui.label(source.document_ppi.map_or_else(
            || t("INFO · Document PPI unavailable. Initial size assumes 300 PPI.").into(),
            |ppi| format!("{} {ppi:.1} PPI", t("Document resolution")),
        ));
        ui.label(if source.embedded_icc { t("Embedded ICC profile") } else { t("INFO · Working profile assumed") });
        if let Some(ppi) = source.minimum_raster_ppi {
            let status = if ppi + 0.5 < self.settings.ppi { "WARNING" } else { "PASS" };
            ui.label(format!("{status} · {} {ppi:.1} PPI", t("Minimum effective raster resolution")));
        }
        if source.unknown_raster_sources > 0 {
            ui.label(format!("{} ({})", t("INFO · Effective resolution unavailable for some placed or cached sources"), source.unknown_raster_sources));
        }
        if !source.raster_layers.is_empty() {
            ui.collapsing(t("Raster Sources"), |ui| {
                for layer in &source.raster_layers {
                    let ppi = layer.effective_ppi.map_or_else(|| t("Unknown").into(), |ppi| format!("{ppi:.1} PPI"));
                    ui.label(format!("{} · {ppi}", layer.name));
                }
                ui.label(t("Earlier enlargement of a raster layer cannot be measured."));
            });
        }
        if prepared.report.bounds.is_none() {
            ui.colored_label(ui.visuals().error_fg_color, t("ERROR · No visible artwork"));
        } else if prepared.report.transparent == 0 {
            ui.label(t("WARNING · No fully transparent pixels"));
        }
        ui.label(format!("{} {} · {} {}", t("Transparent"), prepared.report.transparent, t("Partial alpha"), prepared.report.partial));
        if let Some([x, y, r, b]) = prepared.report.bounds {
            let scale = 1000.0 / f64::from(prepared.output.pixels_per_metre);
            let [w, h] = prepared.output.size;
            ui.label(format!("{} {:.2} × {:.2} mm", t("Artwork bounds"), f64::from(r - x) * scale, f64::from(b - y) * scale));
            ui.label(format!(
                "{} {:.2} / {:.2} / {:.2} / {:.2} mm",
                t("Margins (left / top / right / bottom)"),
                f64::from(x) * scale,
                f64::from(y) * scale,
                f64::from(w - r) * scale,
                f64::from(h - b) * scale
            ));
        }
        if prepared.report.partial > 0 {
            ui.collapsing(t("Alpha Histogram"), |ui| {
                let max = prepared.report.histogram.iter().copied().max().unwrap_or(1).max(1);
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::hover());
                let width = rect.width() / 16.0;
                for (bin, count) in prepared.report.histogram.iter().copied().enumerate() {
                    let left = rect.left() + bin as f32 * width;
                    let bar = Rect::from_min_max(
                        Pos2::new(left, rect.bottom() - count as f32 / max as f32 * rect.height()),
                        Pos2::new(left + width * 0.85, rect.bottom()),
                    );
                    ui.painter().rect_filled(bar, 0.0, ui.visuals().widgets.active.fg_stroke.color);
                }
                ui.label(t("Transparent to opaque"));
            });
        }
        if prepared.report.issue_limit_reached {
            ui.label(t("Additional findings were omitted from the preflight list."));
        }
        let millimetres_per_pixel = 1000.0 / f64::from(prepared.output.pixels_per_metre);
        if [self.settings.stroke_mm, self.settings.gap_mm, self.settings.detail_mm].iter().any(|mm| *mm > 0.0 && *mm < millimetres_per_pixel) {
            ui.label(t("INFO · Some thresholds are smaller than one output pixel."));
        }
        ui.checkbox(&mut self.show_issues, t("Show issue overlays"));
        craft_ui::ComboBox::from_id_salt("dtf-issue-filter").selected_text(self.category.map_or(t("All findings"), category_name)).show_ui(ui, |ui| {
            ui.selectable_value(&mut self.category, None, t("All findings"));
            for category in [Category::Fragment, Category::LowAlpha, Category::ThinStroke, Category::NarrowGap, Category::SmallHole] {
                ui.selectable_value(&mut self.category, Some(category), category_name(category));
            }
        });
        for problem in prepared.report.issues.iter().filter(|i| self.category.is_none_or(|category| i.category == category)) {
            if ui.selectable_label(self.focus == Some(problem.bounds), issue_label(problem)).clicked() {
                self.focus = Some(problem.bounds);
                self.actual_pixels = false;
                self.offset = Vec2::ZERO;
            }
        }
    }
}

fn threshold(ui: &mut egui::Ui, label: &str, value: &mut f64, suffix: &str) {
    ui.label(label);
    ui.add(egui::DragValue::new(value).speed(0.01).range(0.0..=if suffix == "%" { 100.0 } else { 2540.0 }).suffix(suffix));
    ui.end_row();
}

fn category_name(category: Category) -> &'static str {
    match category {
        Category::Fragment => t("Small fragment"),
        Category::LowAlpha => t("Low-alpha fragment"),
        Category::ThinStroke => t("Thin stroke"),
        Category::NarrowGap => t("Narrow gap"),
        Category::SmallHole => t("Small transparent hole"),
    }
}

fn issue_label(problem: &Issue) -> String {
    format!("{} · {:.2} mm · #{}", category_name(problem.category), problem.measure_mm, problem.id)
}

impl DtfDialog {
    fn preview(&mut self, ui: &mut egui::Ui, height: f32, checker: [Color32; 2]) {
        ui.horizontal_wrapped(|ui| {
            let label = |background| {
                t(match background {
                    Background::Checker => "Transparency",
                    Background::Black => "Black garment",
                    Background::White => "White garment",
                    Background::Custom => "Custom garment",
                })
            };
            craft_ui::ComboBox::from_id_salt("dtf-background").selected_text(label(self.background)).show_ui(ui, |ui| {
                for mode in [Background::Checker, Background::Black, Background::White, Background::Custom] {
                    ui.selectable_value(&mut self.background, mode, label(mode));
                }
            });
            if self.background == Background::Custom {
                ui.color_edit_button_srgba(&mut self.custom);
            }
            if ui.button(t("Fit")).clicked() {
                self.actual_pixels = false;
                self.focus = None;
                self.offset = Vec2::ZERO;
                self.zoom = 1.0;
            }
            if ui.button("100%").clicked() {
                self.actual_pixels = true;
                self.focus = None;
                self.offset = Vec2::ZERO;
                self.zoom = 1.0;
            }
            if ui.button("−").on_hover_text(t("Zoom Out")).clicked() {
                self.zoom = (self.zoom / 1.35).max(0.25);
            }
            if ui.button("+").on_hover_text(t("Zoom In")).clicked() {
                self.zoom = (self.zoom * 1.35).min(32.0);
            }
        });
        let (viewport, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), (height - 45.0).max(100.0)), egui::Sense::drag());
        let painter = ui.painter().with_clip_rect(viewport);
        painter.rect_filled(viewport, 0.0, ui.visuals().extreme_bg_color);
        let Some(prepared) = self.prepared.clone() else {
            let message = if self.job.is_some() || self.review_after.is_some() { t("Preparing artwork…") } else { t("Analyze to update the preview.") };
            painter.text(viewport.center(), egui::Align2::CENTER_CENTER, message, egui::FontId::proportional(14.0), ui.visuals().text_color());
            return;
        };
        if response.dragged() {
            self.offset += ui.input(|input| input.pointer.delta());
        }
        let [width, height] = prepared.output.size;
        let size = Vec2::new(width as f32, height as f32);
        let focus = self.focus.map(|[x, y, r, b]| Rect::from_min_max(Pos2::new(x as f32, y as f32), Pos2::new(r as f32, b as f32)));
        let zoom_target = focus.map_or(size, |r| r.size().max(Vec2::splat(8.0)) * 2.0);
        let fit = (viewport.width() / zoom_target.x).min(viewport.height() / zoom_target.y);
        let pixels_per_point = ui.ctx().pixels_per_point();
        let scale = (if self.actual_pixels { pixels_per_point.recip() } else { fit }) * self.zoom;
        let focus_center = focus.map_or(size * 0.5, |r| r.center().to_vec2());
        let mut origin = viewport.center() + self.offset - focus_center * scale;
        if self.actual_pixels && self.zoom == 1.0 {
            origin.x = (origin.x * pixels_per_point).round() / pixels_per_point;
            origin.y = (origin.y * pixels_per_point).round() / pixels_per_point;
        }
        let canvas = Rect::from_min_size(origin, size * scale);
        let visible = canvas.intersect(viewport);
        if !visible.is_positive() {
            return;
        }
        let bg = match self.background {
            Background::Checker => checker[0],
            Background::Black => Color32::BLACK,
            Background::White => Color32::WHITE,
            Background::Custom => self.custom,
        };
        painter.rect_filled(visible, 0.0, bg);
        if self.background == Background::Checker {
            let square = 12.0;
            let alt = checker[1];
            for y in 0..(visible.height() / square).ceil() as usize {
                for x in (y % 2..(visible.width() / square).ceil() as usize).step_by(2) {
                    let origin = visible.min + Vec2::new(x as f32, y as f32) * square;
                    let rect = Rect::from_min_size(origin, Vec2::splat(square)).intersect(visible);
                    painter.rect_filled(rect, 0.0, alt);
                }
            }
        }
        let start = (visible.min - canvas.min) / scale;
        let end = (visible.max - canvas.min) / scale;
        let x = (start.x.floor() as u32).min(width - 1);
        let y = (start.y.floor() as u32).min(height - 1);
        let zoom_step = (scale * pixels_per_point).recip().floor().clamp(1.0, 300_000.0) as u32;
        let region_size = [(end.x.ceil() as u32).clamp(x + 1, width) - x, (end.y.ceil() as u32).clamp(y + 1, height) - y];
        let step = zoom_step.max(region_size[0].max(region_size[1]).div_ceil(1536));
        let region = RectKey { left: x, top: y, width: region_size[0], height: region_size[1], step };
        if self.sampled != Some((region, prepared.id)) {
            let image = preview_image(&prepared, region);
            self.texture = Some(ui.ctx().load_texture("DTF preview", image, egui::TextureOptions::NEAREST));
            self.sampled = Some((region, prepared.id));
        }
        if let Some(texture) = &self.texture {
            let top = canvas.min + Vec2::new(x as f32, y as f32) * scale;
            let span = Vec2::new(region.width as f32, region.height as f32) * scale;
            painter.image(texture.id(), Rect::from_min_size(top, span), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        if self.show_issues {
            let outline = egui::Stroke::new(1.5, ui.visuals().warn_fg_color);
            for issue in prepared.report.issues.iter().filter(|i| self.category.is_none_or(|category| i.category == category)) {
                let [x, y, r, b] = issue.bounds;
                let rect = Rect::from_min_max(canvas.min + Vec2::new(x as f32, y as f32) * scale, canvas.min + Vec2::new(r as f32, b as f32) * scale);
                painter.rect_stroke(rect.expand(1.0), 0.0, outline, egui::StrokeKind::Outside);
            }
        }
    }
}

fn preview_image(prepared: &Prepared, region: RectKey) -> egui::ColorImage {
    let out = [region.width.div_ceil(region.step) as usize, region.height.div_ceil(region.step) as usize];
    let width = prepared.output.size[0] as usize;
    let mut bytes = Vec::with_capacity(out[0] * out[1] * 4);
    for row in 0..out[1] {
        let y = region.top as usize + row * region.step as usize;
        for col in 0..out[0] {
            let x = region.left as usize + col * region.step as usize;
            let index = (y * width + x) * 4;
            bytes.extend_from_slice(&prepared.rgba()[index..index + 4]);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied(out, &bytes)
}
