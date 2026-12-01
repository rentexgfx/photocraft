//! Print PDF options use the same request parser and save lifecycle as automation.

use crate::PhotocraftApp;
use photocraft_color::ColorMode;
use photocraft_engine::file_cmds::PdfParams;
use photocraft_io::pdf::PdfStandard;

mod documents;

pub struct Prompt {
    selection: documents::Selection,
    doc: photocraft_doc::DocId,
    pub path: String,
    pub copy: bool,
    pub record: &'static str,
    pub choice: PdfParams,
    custom_trim: bool,
    trim_mm: [f64; 2],
    downsample: bool,
    ppi: f32,
    error: Option<String>,
}

pub fn wants_prompt(app: &PhotocraftApp, path: &str) -> bool {
    app.session.active().is_some() && photocraft_engine::file_cmds::extension(path).is_some_and(|e| e == "pdf")
}

pub fn park(app: &mut PhotocraftApp, path: String, copy: bool, record: &'static str) -> Result<(), String> {
    if app.save_options_open() {
        return Err(crate::SAVE_OPTIONS_OPEN.into());
    }
    let choice = app.pdf_remembered.clone();
    let doc = &app.session.active().ok_or_else(|| tl!("No document").to_string())?.doc;
    let mm_per_pixel = 25.4 / f64::from(doc.resolution_dpi.max(1.0));
    let natural_trim = [doc.size.width, doc.size.height].map(|px| (f64::from(px) * mm_per_pixel).clamp(0.1, 5080.0));
    let selection = documents::Selection::new(app, app.active_doc_id()?);
    app.pdf_options = Some(Prompt {
        selection,
        doc: app.active_doc_id()?,
        path,
        copy,
        record,
        custom_trim: choice.trim_mm.is_some(),
        trim_mm: choice.trim_mm.unwrap_or(natural_trim),
        downsample: choice.ppi.is_some(),
        ppi: choice.ppi.unwrap_or(300.0),
        choice,
        error: None,
    });
    Ok(())
}

pub fn show(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(p) = &mut app.pdf_options else { return };
    let (mut ok, mut cancel, mut browse) = (false, false, false);
    let modal = egui::Modal::new(egui::Id::unique("pdf-options")).show(ctx, |ui| {
        ui.set_width(560.0);
        ui.label(egui::RichText::new(tl!("Save as PDF")).font(crate::theme::semibold(15.0)));
        crate::widgets::hairline(ui);
        egui::ScrollArea::vertical().id_salt("pdf-options-body").max_height((ctx.content_rect().height() - 145.0).max(180.0)).show(ui, |ui| {
            ui.add_space(8.0);
            browse = p.selection.show(ui);
            crate::widgets::hairline(ui);
            craft_ui::ComboBox::from_label(tl!("Standard"))
                .selected_text(if p.choice.standard == PdfStandard::X4 { "PDF/X-4:2008" } else { tl!("None") })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut p.choice.standard, PdfStandard::X4, "PDF/X-4:2008");
                    ui.selectable_value(&mut p.choice.standard, PdfStandard::None, tl!("None"));
                });
            let mode = match p.choice.mode {
                Some(ColorMode::Rgb) => "RGB",
                Some(ColorMode::Cmyk) => "CMYK",
                Some(ColorMode::Grayscale) => tl!("Grayscale"),
                _ => tl!("Document color mode"),
            };
            craft_ui::ComboBox::from_label(tl!("Color mode")).selected_text(mode).show_ui(ui, |ui| {
                ui.selectable_value(&mut p.choice.mode, None, tl!("Document color mode"));
                ui.selectable_value(&mut p.choice.mode, Some(ColorMode::Rgb), "RGB");
                ui.selectable_value(&mut p.choice.mode, Some(ColorMode::Cmyk), "CMYK");
                ui.selectable_value(&mut p.choice.mode, Some(ColorMode::Grayscale), tl!("Grayscale"));
            });
            ui.add_space(8.0);
            crate::widgets::section_label(ui, tl!("Color profiles"));
            let destination_label = ui.label(tl!("Destination ICC profile (blank uses the document or working profile)"));
            ui.text_edit_singleline(&mut p.choice.destination).labelled_by(destination_label.id);
            if p.choice.standard == PdfStandard::X4 {
                let output_label = ui.label(tl!("Printer ICC output profile"));
                ui.text_edit_singleline(&mut p.choice.output).labelled_by(output_label.id);
                ui.label(tl!("Use the profile supplied by your printer. A working CMYK profile does not describe every press."));
            }
            ui.label(tl!("Enter a profile name or the path to an ICC file."));
            ui.add_space(8.0);
            crate::widgets::section_label(ui, tl!("Content"));
            crate::widgets::checkbox(ui, &mut p.choice.transparency, tl!("Preserve transparency"));
            crate::widgets::checkbox(ui, &mut p.choice.vectors, tl!("Include vector data"));
            ui.label(tl!("Text is exported as outlines. Unsupported effects and vector layers are rasterized with a warning."));
            ui.add_space(8.0);
            crate::widgets::section_label(ui, tl!("Page size"));
            let custom = crate::widgets::checkbox(ui, &mut p.custom_trim, tl!("Custom trim size"));
            if custom.changed() && p.custom_trim {
                p.downsample = true;
            }
            ui.add_enabled_ui(p.custom_trim, |ui| {
                ui.horizontal(|ui| {
                    let width = ui.label(tl!("Width"));
                    let [w, h] = &mut p.trim_mm;
                    ui.add(egui::DragValue::new(w).range(0.1..=5080.0).speed(0.1).suffix(" mm")).labelled_by(width.id);
                    let height = ui.label(tl!("Height"));
                    ui.add(egui::DragValue::new(h).range(0.1..=5080.0).speed(0.1).suffix(" mm")).labelled_by(height.id);
                });
                ui.label(tl!("Artwork is scaled proportionally to fit the trim size."));
            });
            p.choice.trim_mm = p.custom_trim.then_some(p.trim_mm);
            crate::widgets::checkbox(ui, &mut p.choice.crop_marks, tl!("Crop marks"));
            ui.add_space(8.0);
            crate::widgets::section_label(ui, tl!("Image quality"));
            crate::widgets::checkbox(ui, &mut p.downsample, tl!("Downsample raster images"));
            ui.add_enabled_ui(p.downsample, |ui| {
                ui.horizontal(|ui| {
                    let label = ui.label(tl!("Resolution"));
                    ui.add(egui::DragValue::new(&mut p.ppi).range(1.0..=30000.0).suffix(" PPI")).labelled_by(label.id);
                });
            });
            p.choice.ppi = p.downsample.then_some(p.ppi);
            ui.label(tl!("Raster resolution is measured at the exported size. Source pixels are never upsampled."));
            documents::preview(ui, p);
            if let Some(error) = &p.error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        ui.add_space(12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(p.selection.selected() > 0, |ui| {
                ok = crate::widgets::primary_button(ui, documents::button(p), 130.0).clicked();
            });
            cancel = crate::widgets::secondary_button(ui, tl!("Cancel"), 84.0).clicked();
        });
    });
    cancel |= modal.should_close();
    if cancel {
        app.pdf_options = None;
        app.ui.status = tl!("Save canceled").into();
        app.ui.status_error = false;
    } else if browse {
        documents::browse(app);
    } else if ok {
        confirm(app, ctx);
    }
}

pub fn confirm(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(prompt) = app.pdf_options.take() else { return };
    if prompt.selection.selected() == 0 {
        app.pdf_options = Some(prompt);
        return;
    }
    if !prompt.selection.separate && prompt.selection.rows.iter().filter(|r| r.selected).all(|r| r.id == prompt.doc) {
        app.pdf_options = Some(prompt);
        confirm_single(app, ctx);
    } else {
        documents::confirm(app, prompt);
    }
}

fn confirm_single(app: &mut PhotocraftApp, ctx: &egui::Context) {
    let Some(mut prompt) = app.pdf_options.take() else { return };
    let options = app.with_document(prompt.doc, |app| prompt.choice.resolve(&app.session).map_err(|e| e.to_string()));
    let options = match options {
        Ok(options) => options,
        Err(error) => {
            prompt.error = Some(error);
            app.pdf_options = Some(prompt);
            return;
        }
    };
    let mut step = if prompt.record == "file.save" {
        serde_json::json!({})
    } else {
        app.with_document(prompt.doc, |app| Ok(app.save_as_record(&prompt.path))).unwrap_or_else(|_| serde_json::json!({"path": prompt.path}))
    };
    if prompt.record == "file.saveACopy" {
        step = serde_json::json!({"path": prompt.path});
    }
    prompt.choice.record(&mut step);
    let settings = app.with_document(prompt.doc, |app| Ok(crate::ExportSettings { pdf: Some(options), ..app.save_settings() }));
    let settings = match settings {
        Ok(s) => s,
        Err(error) => {
            prompt.error = Some(error);
            app.pdf_options = Some(prompt);
            return;
        }
    };
    app.pdf_remembered = prompt.choice.clone();
    app.write_answered_save(ctx, prompt.doc, prompt.path.clone(), &settings, prompt.copy, (prompt.record, step));
    if app.ui.status_error {
        prompt.error = Some(app.ui.status.clone());
        app.pdf_options = Some(prompt);
    }
}

#[cfg(test)]
mod tests;
