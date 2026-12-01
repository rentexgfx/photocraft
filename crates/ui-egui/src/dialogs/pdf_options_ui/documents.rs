//! Selection and page-group order are local dialog state; export is an engine operation.
use super::Prompt;
use crate::PhotocraftApp;
use photocraft_doc::DocId;
use photocraft_engine::file_cmds::pdf_export::{self, Plan};
use serde_json::{Value, json};

pub(super) struct Row {
    pub id: DocId,
    pub name: String,
    path: Option<String>,
    pub selected: bool,
    pub split: bool,
    boards: usize,
    pages: usize,
}

pub(super) struct Selection {
    pub rows: Vec<Row>,
    pub separate: bool,
    pub folder: Option<String>,
    preview: Option<(Value, Plan)>,
}

impl Selection {
    pub fn new(app: &PhotocraftApp, current: DocId) -> Self {
        Self {
            rows: app
                .session
                .documents()
                .iter()
                .map(|st| {
                    let boards = st.doc.artboards();
                    Row {
                        id: st.doc.id,
                        name: st.doc.name.clone(),
                        path: st.path.clone(),
                        selected: st.doc.id == current,
                        split: false,
                        boards: boards.len(),
                        pages: if boards.is_empty() { 1 } else { boards.iter().filter(|b| !b.2.rect.is_empty()).count() },
                    }
                })
                .collect(),
            separate: false,
            folder: cfg!(target_arch = "wasm32").then(|| ".".into()),
            preview: None,
        }
    }

    pub fn sort(&mut self, descending: bool) {
        self.rows.sort_by(|a, b| {
            let order = a.name.to_lowercase().cmp(&b.name.to_lowercase());
            if descending { order.reverse() } else { order }
        });
    }

    pub fn move_row(&mut self, from: usize, to: usize) {
        if from < self.rows.len() && to < self.rows.len() {
            let row = self.rows.remove(from);
            self.rows.insert(to, row);
        }
    }

    pub fn selected(&self) -> usize {
        self.rows.iter().filter(|r| r.selected).count()
    }

    pub fn request(&self, prompt: &Prompt) -> Value {
        let documents: Vec<_> = self
            .rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| {
                json!({"document": r.id.0,
            "artboards": if r.split { "separate" } else { "combined" }})
            })
            .collect();
        let mut p = json!({"documents": documents, "mode": if self.separate { "separate" } else { "combined" },
            "path": prompt.path, "dir": self.folder});
        prompt.choice.record(&mut p);
        p
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        crate::widgets::section_label(ui, tl!("Open documents"));
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Select All")).clicked() {
                for row in &mut self.rows {
                    row.selected = true;
                }
            }
            if ui.button(tl!("Deselect All")).clicked() {
                for row in &mut self.rows {
                    row.selected = false;
                }
            }
            if ui.button(tl!("A–Z")).clicked() {
                self.sort(false);
            }
            if ui.button(tl!("Z–A")).clicked() {
                self.sort(true);
            }
        });
        ui.label(tl!("Drag the handle to reorder documents, or use Move Up / Move Down."));
        let mut movement = None;
        let separate = self.separate;
        let len = self.rows.len();
        egui::ScrollArea::vertical().id_salt("pdf-document-list").max_height(180.0).show(ui, |ui| {
            for (index, row) in self.rows.iter_mut().enumerate() {
                ui.push_id(row.id.0, |ui| {
                    let response = ui
                        .vertical(|ui| {
                            ui.horizontal(|ui| {
                                let label = tl!("Drag to reorder");
                                let height = ui.spacing().interact_size.y;
                                let handle = crate::widgets::drag_grip(ui, height, label).on_hover_text(label);
                                handle.dnd_set_drag_payload(row.id);
                                let (rect, checkbox) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::click());
                                let checkbox = checkbox.on_hover_cursor(egui::CursorIcon::PointingHand);
                                if checkbox.clicked() {
                                    row.selected = !row.selected;
                                }
                                checkbox.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), row.selected, &row.name));
                                let tokens = crate::theme::Tokens::get(ui.ctx());
                                crate::widgets::check_box(ui.painter(), rect, row.selected, checkbox.hovered(), checkbox.is_pointer_button_down_on(), &tokens);
                                crate::widgets::elided_label(ui, &row.name, (ui.available_width() - 155.0).max(50.0))
                                    .on_hover_text(row.path.as_deref().unwrap_or(&row.name));
                                if ui.add_enabled(index > 0, egui::Button::new(tl!("Move Up"))).clicked() {
                                    movement = Some((row.id, index.saturating_sub(1), false));
                                }
                                if ui.add_enabled(index + 1 < len, egui::Button::new(tl!("Move Down"))).clicked() {
                                    movement = Some((row.id, index + 1, false));
                                }
                            });
                            if row.boards > 0 {
                                ui.indent("artboards", |ui| {
                                    ui.label(tl!("This document contains artboards."));
                                    if separate {
                                        ui.add_enabled_ui(row.selected, |ui| {
                                            craft_ui::ComboBox::from_id_salt("artboard-output")
                                                .selected_text(if row.split { tl!("One PDF per artboard") } else { tl!("All artboards in one PDF") })
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(&mut row.split, false, tl!("All artboards in one PDF"));
                                                    ui.selectable_value(&mut row.split, true, tl!("One PDF per artboard"));
                                                });
                                        });
                                    } else {
                                        ui.label(tl!("All artboards become pages in the combined PDF."));
                                    }
                                });
                            }
                        })
                        .response;
                    if let Some(source) = response.dnd_hover_payload::<DocId>() {
                        let after = ui.input(|i| i.pointer.hover_pos().is_some_and(|p| p.y >= response.rect.center().y));
                        let y = if after { response.rect.bottom() } else { response.rect.top() };
                        let tokens = crate::theme::Tokens::get(ui.ctx());
                        ui.painter()
                            .line_segment([egui::pos2(response.rect.left(), y), egui::pos2(response.rect.right(), y)], egui::Stroke::new(2.0, tokens.accent));
                        if response.dnd_release_payload::<DocId>().is_some() {
                            movement = Some((*source, index + usize::from(after), true));
                        }
                    }
                });
            }
        });
        if let Some((id, mut to, insertion_slot)) = movement
            && let Some(from) = self.rows.iter().position(|r| r.id == id)
        {
            if insertion_slot && from < to {
                to = to.saturating_sub(1);
            }
            if to >= len {
                to = len.saturating_sub(1);
            }
            self.move_row(from, to);
        }
        ui.horizontal_wrapped(|ui| {
            ui.radio_value(&mut self.separate, false, tl!("All in one PDF"));
            ui.radio_value(&mut self.separate, true, tl!("Separate PDFs"));
        });
        let pages: usize = self.rows.iter().filter(|r| r.selected).map(|r| r.pages).sum();
        let files = if self.separate {
            self.rows.iter().filter(|r| r.selected).map(|r| if r.split && r.boards > 0 { r.pages } else { 1 }).sum()
        } else {
            usize::from(self.selected() > 0)
        };
        ui.label(crate::i18n::fmt(
            tl!("{documents} documents · {pages} pages · {files} PDF files"),
            &[("documents", &self.selected().to_string()), ("pages", &pages.to_string()), ("files", &files.to_string())],
        ));
        let mut browse = false;
        if self.separate && cfg!(target_arch = "wasm32") {
            ui.label(tl!("PDF files are downloaded separately. Your browser chooses the output folder."));
        } else if self.separate {
            ui.horizontal(|ui| {
                let folder = self.folder.as_deref().unwrap_or(tl!("Choose an output folder"));
                crate::widgets::elided_label(ui, folder, (ui.available_width() - 135.0).max(50.0)).on_hover_text(folder);
                browse = ui.button(tl!("Choose Folder…")).clicked();
            });
        }
        browse
    }
}

pub(super) fn browse(app: &mut PhotocraftApp) {
    let result = app.ask_folder(|app, folder| {
        if let Some(p) = &mut app.pdf_options {
            p.selection.folder = Some(folder);
            p.selection.preview = None;
        }
        Ok(Value::Null)
    });
    if let Err(error) = result
        && let Some(p) = &mut app.pdf_options
    {
        p.error = Some(error);
    }
}

pub(super) fn confirm(app: &mut PhotocraftApp, mut prompt: Prompt) {
    if prompt.selection.separate && prompt.selection.folder.is_none() {
        app.pdf_options = Some(prompt);
        browse(app);
        return;
    }
    let signature = prompt.selection.request(&prompt);
    let reviewed = prompt.selection.preview.take().filter(|(request, _)| *request == signature);
    let mut request = signature.clone();
    let plan = match reviewed {
        Some((_, plan)) => {
            let names: Vec<_> =
                plan.files().iter().map(|path| std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
            request["names"] = json!(names);
            plan
        }
        None => match pdf_export::prepare(&app.session, &request) {
            Ok(plan) if prompt.selection.separate => {
                prompt.selection.preview = Some((signature, plan));
                prompt.error = None;
                app.pdf_options = Some(prompt);
                return;
            }
            Ok(plan) => plan,
            Err(error) => {
                prompt.error = Some(error.to_string());
                app.pdf_options = Some(prompt);
                return;
            }
        },
    };
    app.pdf_remembered = prompt.choice.clone();
    // Native workers use atomic writes; browser downloads stay with platform services.
    let result = if !cfg!(target_arch = "wasm32") {
        app.run(pdf_export::COMMAND, request)
    } else if let Some(write) = app.services.write.as_mut() {
        plan.write_with(&Default::default(), |path, bytes| write(path, bytes).map_err(photocraft_engine::EngineError::Other)).map_err(|e| e.to_string())
    } else {
        Err("No PDF writer configured".into())
    };
    match result {
        Ok(reply) => {
            if reply.get("job").is_none() {
                if cfg!(target_arch = "wasm32") {
                    photocraft_engine::actions_cmds::note_automation_step(&mut app.session, pdf_export::COMMAND, &signature);
                    app.session.journal.push((pdf_export::COMMAND.into(), signature));
                }
                let warnings: Vec<String> =
                    reply["warnings"].as_array().map(|v| v.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
                crate::notices::io_warnings(app, tl!("PDF export"), &warnings);
                app.ui.status = tl!("PDF export finished").into();
                app.ui.status_error = false;
            }
        }
        Err(error) => {
            app.ui.status = error.clone();
            app.ui.status_error = true;
            prompt.error = Some(error);
            app.pdf_options = Some(prompt);
        }
    }
}

pub(super) fn preview(ui: &mut egui::Ui, p: &mut Prompt) {
    let signature = p.selection.request(p);
    if p.selection.preview.as_ref().is_some_and(|(request, _)| *request != signature) {
        p.selection.preview = None;
    }
    if let Some((_, plan)) = &p.selection.preview {
        crate::widgets::section_label(ui, tl!("Files to export"));
        egui::ScrollArea::vertical().id_salt("pdf-output-list").max_height(100.0).show(ui, |ui| {
            for path in plan.files() {
                ui.label(path);
            }
        });
        ui.label(tl!("Existing files are kept. Confirm to write these PDF files."));
    }
}

pub(super) fn button(p: &Prompt) -> &'static str {
    if p.selection.separate && p.selection.preview.is_none() { tl!("Review filenames") } else { tl!("Save PDF") }
}
