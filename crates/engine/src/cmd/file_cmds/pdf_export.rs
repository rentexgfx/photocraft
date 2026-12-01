//! Ordered PDF delivery copies of open documents, shared by UI and automation.
use super::{PdfParams, paths};
use crate::{
    CommandSpec, EngineError, Result, Session,
    jobs::{self, JobCtx},
};
use photocraft_doc::{Document, LayerId};
use photocraft_io::pdf::PdfOptions;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};

pub const COMMAND: &str = "file.export.documentsToPdf";
const MAX_OUTPUTS: usize = 10_000;

fn bad(message: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: COMMAND.into(), msg: message.into() }
}

#[derive(Clone)]
struct Source {
    doc: Arc<Document>,
    options: PdfOptions,
    path: Option<String>,
}

#[derive(Clone)]
struct Output {
    path: String,
    sources: Vec<Source>,
}

/// Frozen sources and exact reviewed output paths. Never changes document save identity.
#[derive(Clone)]
pub struct Plan {
    outputs: Vec<Output>,
    separate: bool,
    spots: bool,
    authorize: Option<fn(&str, &Value) -> Result<()>>,
}

impl Plan {
    pub fn files(&self) -> Vec<String> {
        self.outputs.iter().map(|o| o.path.clone()).collect()
    }

    pub fn pages(&self) -> usize {
        self.outputs
            .iter()
            .flat_map(|o| &o.sources)
            .map(|s| {
                let boards = s.doc.artboards();
                if boards.is_empty() { 1 } else { boards.iter().filter(|b| !b.2.rect.is_empty()).count() }
            })
            .sum()
    }

    /// Encode sequentially; the writer can be native, a browser download or a capability.
    /// A failed file leaves completed files in place and names them in the error.
    pub fn write_with(&self, ctx: &JobCtx, mut write: impl FnMut(&str, &[u8]) -> Result<()>) -> Result<Value> {
        let _authorization = jobs::render_authorization_scope(self.authorize);
        let mut files = Vec::<String>::new();
        let mut warnings = Vec::<String>::new();
        for (index, output) in self.outputs.iter().enumerate() {
            let result: Result<()> = (|| {
                ctx.check()?;
                for source in &output.sources {
                    source.doc.scratch_health().map_err(EngineError::Other)?;
                }
                let rendered = ctx
                    .stage(
                        index as f32 / self.outputs.len() as f32,
                        (index + 1) as f32 / self.outputs.len() as f32,
                        &format!("Exporting {}", output.path),
                        |ctl| {
                            // Resolve relative linked content against its own source, never the active tab.
                            let sources: Vec<_> = output.sources.iter().map(|s| (s.doc.as_ref(), &s.options, s.doc.metadata.xmp.as_deref())).collect();
                            if let Some(source) = output.sources.first().filter(|_| output.sources.len() == 1) {
                                let _document = crate::doc_path::scope(source.path.as_deref().map(std::path::Path::new));
                                return photocraft_io::pdf::export_print(&source.doc, &source.options, self.spots, source.doc.metadata.xmp.as_deref(), ctl);
                            }
                            photocraft_io::pdf::export_print_documents_scoped(&sources, self.spots, ctl, |index| {
                                crate::doc_path::scope(output.sources.get(index).and_then(|s| s.path.as_deref()).map(std::path::Path::new))
                            })
                        },
                    )
                    .map_err(|e| match e {
                        photocraft_io::IoError::Cancelled => EngineError::Cancelled,
                        other => EngineError::Other(other.to_string()),
                    })?;
                for source in &output.sources {
                    source.doc.scratch_health().map_err(EngineError::Other)?;
                }
                ctx.commit()?;
                write(&output.path, &rendered.bytes)?;
                warnings.extend(rendered.warnings);
                Ok(())
            })();
            if let Err(error) = result {
                if files.is_empty() && matches!(&error, EngineError::Cancelled) {
                    return Err(error);
                }
                let documents = output.sources.iter().map(|s| s.doc.name.as_str()).collect::<Vec<_>>().join(", ");
                return Err(EngineError::Other(format!(
                    "PDF export failed for {documents} ({}): {error}. Completed files: {}",
                    output.path,
                    if files.is_empty() { "none".into() } else { files.join(", ") }
                )));
            }
            files.push(output.path.clone());
        }
        Ok(json!({"files": files, "warnings": warnings, "pages": self.pages()}))
    }

    pub fn write_native(&self, ctx: &JobCtx) -> Result<Value> {
        self.write_with(ctx, |path, bytes| {
            if self.separate {
                photocraft_format::write_noreplace(std::path::Path::new(path), bytes).map_err(|e| EngineError::Other(e.to_string()))
            } else {
                paths::write_file(path, bytes)
            }
        })
    }
}

/// Existence is supplied by the caller so automation never probes ambient paths.
pub fn prepare_with(s: &Session, p: &Value, mut exists: impl FnMut(&str) -> Result<bool>) -> Result<Plan> {
    let _authorization = jobs::render_authorization_scope(s.authorize);
    if jobs::authorization_installed() {
        // Working aliases can resolve to local ICC paths in an existing desktop session.
        for spec in [&s.color.settings.working_rgb, &s.color.settings.working_cmyk, &s.color.settings.working_gray] {
            PdfParams { destination: spec.clone(), ..Default::default() }.validate_automation()?;
        }
    }
    let entries = p
        .get("documents")
        .and_then(Value::as_array)
        .filter(|v| !v.is_empty() && v.len() <= 1024)
        .ok_or_else(|| bad("`documents` must contain 1..1024 ordered document selections"))?;
    let separate = match p.get("mode").map(|v| v.as_str().ok_or_else(|| bad("`mode` must be a string"))).transpose()?.unwrap_or("combined") {
        "combined" => false,
        "separate" => true,
        _ => return Err(bad("`mode` must be combined or separate")),
    };
    let target_key = if separate { "dir" } else { "path" };
    let target = p
        .get(target_key)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty() && v.len() <= 4096 && !v.contains('\0'))
        .ok_or_else(|| bad(format!("`{target_key}` must be a non-empty path")))?;
    if !separate && !paths::extension(target).is_some_and(|e| e == "pdf") {
        return Err(bad("Combined output must have a .pdf extension"));
    }
    let choice = PdfParams::parse(p, COMMAND)?.unwrap_or_default();
    let spots = super::pdf_spot_plates_param(p, COMMAND)?;
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    for entry in entries {
        let id = entry.get("document").and_then(Value::as_u64).ok_or_else(|| bad("Each selection needs a document ID"))?;
        if !seen.insert(id) {
            return Err(bad("Duplicate document ID"));
        }
        let st = s.documents().iter().find(|st| st.doc.id.0 == id).ok_or_else(|| bad(format!("Document {id} is no longer open")))?;
        // Artboard splitting clones layers; reject hostile depth before recursive Clone.
        if st.doc.max_group_depth() > photocraft_doc::MAX_GROUP_DEPTH {
            return Err(bad(format!("{}: PDF layer nesting limit exceeded", st.doc.name)));
        }
        let split = match entry.get("artboards").map(|v| v.as_str().ok_or_else(|| bad("`artboards` must be a string"))).transpose()?.unwrap_or("combined") {
            "combined" => false,
            "separate" => true,
            _ => return Err(bad("`artboards` must be combined or separate")),
        };
        let options = choice.resolve_document(&st.doc, &s.color.settings)?;
        let boards = st.doc.artboards();
        if separate && split && !boards.is_empty() {
            for (board, name, artboard) in boards {
                if artboard.rect.is_empty() {
                    continue;
                }
                let doc = artboard_document(&st.doc, board, name)?;
                groups.push((name.to_string(), vec![Source { doc: Arc::new(doc), options: options.clone(), path: st.path.clone() }]));
                if groups.len() > MAX_OUTPUTS {
                    return Err(bad("Too many PDF files (limit 10000)"));
                }
            }
        } else {
            groups.push((paths::stem(&st.doc.name), vec![Source { doc: st.doc.clone(), options, path: st.path.clone() }]));
        }
    }
    if groups.is_empty() {
        return Err(bad("Selected artboards have no area"));
    }
    if !separate {
        return Ok(Plan {
            outputs: vec![Output { path: target.into(), sources: groups.into_iter().flat_map(|(_, v)| v).collect() }],
            separate,
            spots,
            authorize: s.authorize,
        });
    }
    let explicit = match p.get("names") {
        None => None,
        Some(Value::Array(names)) if names.len() == groups.len() => Some(names),
        _ => return Err(bad("`names` must match the number of output files")),
    };
    let mut claimed = HashSet::new();
    let mut outputs = Vec::new();
    for (index, (name, sources)) in groups.into_iter().enumerate() {
        let mut name: String = name.chars().take(80).collect();
        while name.len() > 200 {
            name.pop();
        }
        let base = paths::sanitize(&name);
        let mut suffix = 1u32;
        let path = loop {
            let name = if let Some(names) = explicit {
                let name = names.get(index).and_then(Value::as_str).ok_or_else(|| bad("Output name must be a string"))?;
                if name.len() > 240 || name.contains(['/', '\\']) || !name.ends_with(".pdf") || paths::sanitize(name) != name {
                    return Err(bad("Output names must be safe single-component .pdf filenames"));
                }
                name.to_string()
            } else if suffix == 1 {
                format!("{base}.pdf")
            } else {
                format!("{base}-{suffix}.pdf")
            };
            let path = paths::join(target, &name);
            if !claimed.contains(&name.to_lowercase()) && !claimed.contains(&name.to_uppercase()) && !exists(&path)? {
                // Both folds are needed for Windows sigma and macOS Kelvin-sign collisions.
                claimed.insert(name.to_lowercase());
                claimed.insert(name.to_uppercase());
                break path;
            }
            if explicit.is_some() {
                return Err(bad(format!("Output {name} is now occupied; review the filenames again")));
            }
            suffix = suffix.checked_add(1).filter(|n| *n <= 100_000).ok_or_else(|| bad("Too many filename collisions"))?;
        };
        outputs.push(Output { path, sources });
    }
    Ok(Plan { outputs, separate, spots, authorize: s.authorize })
}

fn artboard_document(doc: &Document, id: LayerId, name: &str) -> Result<Document> {
    let layer = doc.layer(id).cloned().ok_or_else(|| bad("Artboard disappeared"))?;
    let mut one = doc.clone();
    one.name = name.into();
    one.layers = vec![layer];
    Ok(one)
}

pub fn prepare(s: &Session, p: &Value) -> Result<Plan> {
    prepare_with(s, p, |path| {
        #[cfg(not(target_arch = "wasm32"))]
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(EngineError::Other(e.to_string())),
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = path;
            Ok(false)
        }
    })
}

fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let plan = prepare(s, p)?;
    jobs::run(s, "Export documents to PDF", false, move |ctx| plan.write_native(ctx), |_, result| Ok(result))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: COMMAND,
        label: "Documents to PDF…",
        menu: &[],
        shortcut: None,
        journal: true,
        params: r#"{"documents":[{"document":id,"artboards":"combined|separate"="combined"},…],"mode":"combined|separate"="combined","path":str? (combined PDF),"dir":str? (separate PDFs),"names":[str,…]? (reviewed filenames; refuse collisions),"pdfStandard":"none|x4-2008"="none","pdfColorMode":"document|rgb|cmyk|gray"="document","pdfDestinationProfile":str?,"pdfOutputProfile":str="working-cmyk","pdfTransparency":bool=true,"pdfIncludeVectors":bool=true,"pdfRasterPpi":1..30000?,"pdfTrimMm":[width,height]? (millimeters),"pdfCropMarks":bool=false,"pdfSpotPlates":bool=true} → {files,warnings,pages}"#,
        enabled: super::native_doc,
        run,
    }]
}

#[cfg(test)]
mod tests;
