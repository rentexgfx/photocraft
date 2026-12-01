use super::*;
use crate::{ExportSettings, FormatChoices, Services};
use serde_json::json;
use std::{cell::RefCell, rc::Rc};

fn app() -> PhotocraftApp {
    let mut app = PhotocraftApp::new(photocraft_engine::Session::new(), Services::default());
    app.run("file.new", json!({"width":8,"height":8})).unwrap();
    app.session.active_mut().unwrap().path = Some("master.psd".into());
    app
}

#[test]
fn pdf_prompt_writes_a_copy_and_records_all_options() {
    let mut app = app();
    let written = Rc::new(RefCell::new(Vec::<ExportSettings>::new()));
    let capture = written.clone();
    app.services.export = Some(Box::new(move |_, _, settings| {
        capture.borrow_mut().push(settings.clone());
        Ok((b"pdf".to_vec(), Vec::new()))
    }));
    app.services.write = Some(Box::new(|_, _| Ok(())));
    app.save_as(Some("print.pdf".into())).unwrap();
    assert!(app.pdf_options.is_some());
    assert!(written.borrow().is_empty());
    assert!(!crate::menus::modal_allows(&app, "layer.new.layer"));
    let choice = &mut app.pdf_options.as_mut().unwrap().choice;
    choice.mode = Some(ColorMode::Cmyk);
    choice.trim_mm = Some([70.0, 35.0]);
    choice.crop_marks = true;
    choice.ppi = Some(300.0);
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_none(), "{}", app.ui.status);
    assert_eq!(written.borrow().len(), 1);
    let choices = written.borrow();
    let options = choices[0].pdf.as_ref().unwrap();
    assert_eq!(options.standard, PdfStandard::X4);
    assert_eq!(options.color_mode, Some(ColorMode::Cmyk));
    assert!(options.transparency && options.vectors);
    assert_eq!(options.trim_mm, Some([70.0, 35.0]));
    assert!(options.crop_marks);
    assert_eq!(options.raster_ppi, Some(300.0));
    assert_eq!(app.session.active().unwrap().path.as_deref(), Some("master.psd"));
    let (_, params) = app.session.journal.last().unwrap();
    assert_eq!(params["pdfStandard"], "x4-2008");
    assert_eq!(params["pdfColorMode"], "cmyk");
    assert_eq!(params["pdfTrimMm"], json!([70.0, 35.0]));
    assert_eq!(params["pdfCropMarks"], true);
    assert_eq!(params["pdfRasterPpi"], 300.0);
}

#[test]
fn invalid_profile_or_write_failure_keeps_the_prompt_and_master() {
    let mut app = app();
    park(&mut app, "print.pdf".into(), true, "file.saveACopy").unwrap();
    app.pdf_options.as_mut().unwrap().choice.output = "srgb".into();
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.as_ref().unwrap().error.is_some());
    assert_eq!(app.session.active().unwrap().path.as_deref(), Some("master.psd"));
    app.pdf_options.as_mut().unwrap().choice.output = "working-cmyk".into();
    app.services.export = Some(Box::new(|_, _, _| Ok((vec![1], Vec::new()))));
    app.services.write = Some(Box::new(|_, _| Err("disk full".into())));
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_some());
    assert!(app.ui.status_error);
    assert!(app.session.journal.iter().all(|(id, _)| id != "file.saveACopy"));
}

#[test]
fn scripted_choices_skip_the_prompt_and_non_pdf_saves_ignore_profiles() {
    let mut app = app();
    app.services.export = Some(Box::new(|_, _, _| Ok((vec![1], Vec::new()))));
    app.services.write = Some(Box::new(|_, _| Ok(())));
    let choices = FormatChoices::from_params(&json!({"pdfStandard":"none","pdfTransparency":true}), "file.saveAs").unwrap();
    app.session.active_mut().unwrap().path = Some("photo.jpg".into());
    app.save_as_with(Some("print.pdf".into()), choices).unwrap();
    assert!(app.pdf_options.is_none());
    assert_eq!(app.session.active().unwrap().path.as_deref(), Some("photo.jpg"));
    let choices = FormatChoices::from_params(&json!({"pdfOutputProfile":"missing.icc","pdfStandard":"x4"}), "file.saveAs").unwrap();
    assert!(choices.apply(ExportSettings::default(), &app.session, "image.png").unwrap().pdf.is_none());
    assert!(choices.pdf.as_ref().unwrap().validate_automation().is_err());
}

#[test]
fn pdf_dialog_draws_in_both_themes() {
    for theme in [crate::theme::ThemeKind::Pro, crate::theme::ThemeKind::ProLight] {
        let mut app = app();
        park(&mut app, "print.pdf".into(), true, "file.saveACopy").unwrap();
        let builder =
            egui_kittest::Harness::builder().with_size(egui::vec2(700.0, 700.0)).with_context_setup(move |ctx| PhotocraftApp::setup_context(ctx, theme));
        let builder = if std::env::var_os("PHOTOCRAFT_PDF_SNAPSHOTS").is_some() { builder.wgpu() } else { builder };
        let mut harness = builder.build_ui_state(|ui, app| show(app, ui.ctx()), app);
        harness.run_steps(2);
        if let Some(dir) = std::env::var_os("PHOTOCRAFT_PDF_SNAPSHOTS") {
            std::fs::create_dir_all(&dir).unwrap();
            harness.render().unwrap().save(std::path::PathBuf::from(dir).join(format!("pdf-{theme:?}.png"))).unwrap();
        }
    }
}

fn several() -> PhotocraftApp {
    let mut app = app();
    std::sync::Arc::make_mut(&mut app.session.active_mut().unwrap().doc).name = "Zulu.pcraft".into();
    app.session
        .add_document(photocraft_doc::Document::new("Alpha.pcraft", photocraft_doc::Size::new(8, 8), ColorMode::Rgb, photocraft_color::SampleType::U16), None);
    app
}

#[test]
fn selection_starts_with_current_document_and_sorting_keeps_identity() {
    let mut app = several();
    let current = app.session.active().unwrap().doc.id;
    park(&mut app, "combined.pdf".into(), true, "file.saveAs").unwrap();
    let p = app.pdf_options.as_mut().unwrap();
    assert_eq!(p.selection.selected(), 1);
    assert_eq!(p.selection.rows.iter().find(|r| r.selected).unwrap().id, current);
    assert_eq!(p.selection.rows[0].name, "Zulu.pcraft");
    p.selection.sort(false);
    assert_eq!(p.selection.rows[0].name, "Alpha.pcraft");
    assert_eq!(p.selection.rows[0].id, current);
    p.selection.sort(true);
    assert_eq!(p.selection.rows[0].name, "Zulu.pcraft");
    p.selection.move_row(1, 0);
    assert_eq!(p.selection.rows[0].id, current);
    assert_eq!(p.selection.request(p)["documents"], json!([{"document": current.0, "artboards":"combined"}]));
}

#[test]
fn select_all_and_deselect_all_are_real_dialog_controls() {
    use egui_kittest::kittest::Queryable;
    let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(900.0, 1100.0)).build_eframe(|cc| {
        PhotocraftApp::setup_context(&cc.egui_ctx, crate::theme::ThemeKind::Pro);
        several()
    });
    park(h.state_mut(), "combined.pdf".into(), true, "file.saveAs").unwrap();
    // The centered modal moves as its measured content grows during its first frames.
    h.run_steps(16);
    h.get_by_label("Select All").click();
    h.run_steps(2);
    assert_eq!(h.state().pdf_options.as_ref().unwrap().selection.selected(), 2);
    h.get_by_label("Deselect All").click();
    h.run_steps(2);
    assert_eq!(h.state().pdf_options.as_ref().unwrap().selection.selected(), 0);
    h.get_by_label("Cancel").click();
    h.run_steps(2);
    assert!(h.state().pdf_options.is_none());
}

#[test]
fn empty_selection_never_writes_or_changes_documents() {
    let mut app = several();
    app.services.write = Some(Box::new(|_, _| panic!("must not write")));
    let before = app.session.active().unwrap().doc.clone();
    park(&mut app, "combined.pdf".into(), true, "file.saveAs").unwrap();
    for row in &mut app.pdf_options.as_mut().unwrap().selection.rows {
        row.selected = false;
    }
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_some());
    assert!(std::sync::Arc::ptr_eq(&before, &app.session.active().unwrap().doc));
}

#[test]
fn separate_export_reviews_names_before_writing_and_keeps_masters() {
    let mut app = several();
    app.background_jobs = false;
    let dir = tempfile::tempdir().unwrap();
    let current = app.session.active_index();
    let before: Vec<_> = app.session.documents().iter().map(|st| (st.path.clone(), st.revision, st.saved_revision)).collect();
    park(&mut app, "combined.pdf".into(), true, "file.saveAs").unwrap();
    let p = app.pdf_options.as_mut().unwrap();
    p.choice.standard = PdfStandard::None;
    p.selection.separate = true;
    p.selection.folder = Some(dir.path().to_string_lossy().into_owned());
    for row in &mut p.selection.rows {
        row.selected = true;
    }
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_some(), "first click only reviews filenames");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_none(), "{}", app.ui.status);
    for name in ["Zulu.pdf", "Alpha.pdf"] {
        assert!(std::fs::read(dir.path().join(name)).unwrap().starts_with(b"%PDF"));
    }
    assert_eq!(app.session.active_index(), current);
    let after: Vec<_> = app.session.documents().iter().map(|st| (st.path.clone(), st.revision, st.saved_revision)).collect();
    assert_eq!(after, before);
    assert_eq!(app.session.journal.iter().filter(|(id, _)| id == photocraft_engine::file_cmds::pdf_export::COMMAND).count(), 1);
}

#[test]
fn changing_selection_invalidates_the_review_before_any_write() {
    let mut app = several();
    let dir = tempfile::tempdir().unwrap();
    park(&mut app, "combined.pdf".into(), true, "file.saveAs").unwrap();
    let p = app.pdf_options.as_mut().unwrap();
    p.choice.standard = PdfStandard::None;
    p.selection.separate = true;
    p.selection.folder = Some(dir.path().to_string_lossy().into_owned());
    confirm(&mut app, &egui::Context::default());
    app.pdf_options.as_mut().unwrap().selection.rows[0].selected = true;
    confirm(&mut app, &egui::Context::default());
    assert!(app.pdf_options.is_some());
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn cancelling_folder_choice_preserves_pdf_options() {
    let mut app = several();
    let (picker, asked) = crate::file_dialog::fake(vec![None]);
    app.services.file_dialog = Some(picker);
    park(&mut app, "combined.pdf".into(), true, "file.saveAs").unwrap();
    app.pdf_options.as_mut().unwrap().selection.separate = true;
    confirm(&mut app, &egui::Context::default());
    for _ in 0..3 {
        app.poll_file_dialog(&egui::Context::default(), None);
    }
    assert!(matches!(asked.borrow().as_slice(), [crate::file_dialog::FileDialogRequest::Folder { .. }]));
    assert!(app.pdf_options.is_some());
    assert!(app.pdf_options.as_ref().unwrap().selection.folder.is_none());
}
