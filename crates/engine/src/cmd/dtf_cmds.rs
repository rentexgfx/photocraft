#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;

use serde_json::Value;

use crate::{EngineError, Result, Session, commands::CommandSpec, dtf};

fn analyze(session: &mut Session, params: &Value) -> Result<Value> {
    let doc = session.active().ok_or(EngineError::NoDocument)?.doc.clone();
    let mut settings = dtf::Settings::for_document(&doc);
    if let Some(value) = params.get("settings") {
        let invalid = |msg: String| EngineError::BadParams { cmd: "dtf.analyze".into(), msg };
        let fields = value.as_object().ok_or_else(|| invalid("settings must be an object".into()))?;
        let defaults = serde_json::to_value(settings).map_err(|error| invalid(error.to_string()))?;
        let mut defaults = defaults.as_object().cloned().ok_or_else(|| invalid("missing DTF defaults".into()))?;
        defaults.extend(fields.clone());
        settings = serde_json::from_value(Value::Object(defaults)).map_err(|error| invalid(error.to_string()))?;
    }
    dtf::analysis_job(session, doc, settings)
}

#[cfg(not(target_arch = "wasm32"))]
fn export(session: &mut Session, params: &Value) -> Result<Value> {
    if session.authorize.is_some() {
        // Remote callers require the workspace's handle-based publication, including verification.
        return Err(EngineError::Disabled("dtf.export".into(), "DTF file export is only available in a local session".into()));
    }
    let (result, path, overwrite) = export_args(session, params)?;
    let label = "Export DTF PNG";
    crate::jobs::run(session, label, false, move |ctx| dtf::write(&result, &path, overwrite, ctx), |_, value| Ok(value))
}

#[cfg(not(target_arch = "wasm32"))]
fn export_args(session: &Session, params: &Value) -> Result<(Arc<dtf::Prepared>, std::path::PathBuf, bool)> {
    let bad = |msg: &str| EngineError::BadParams { cmd: "dtf.export".into(), msg: msg.into() };
    let id = params.get("resultId").and_then(Value::as_u64).ok_or_else(|| bad("resultId is required"))?;
    let result = dtf::prepared(session, id).ok_or_else(|| bad("DTF preflight result expired"))?;
    let path = params.get("path").and_then(Value::as_str).filter(|s| !s.trim().is_empty()).ok_or_else(|| bad("path is required"))?;
    let path = std::path::PathBuf::from(path);
    if session.documents().iter().filter_map(|doc| doc.path.as_deref()).any(|opened| crate::file_cmds::same_destination(opened, &path)) {
        return Err(bad("Choose a different destination from the open source document"));
    }
    let overwrite = match params.get("overwrite") {
        Some(value) => value.as_bool().ok_or_else(|| bad("overwrite must be a boolean"))?,
        None => false,
    };
    Ok((result, path, overwrite))
}

#[cfg(target_arch = "wasm32")]
fn export(_: &mut Session, _: &Value) -> Result<Value> {
    Err(EngineError::Disabled("dtf.export".into(), "DTF file export requires the desktop build".into()))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: "dtf.analyze",
            label: "DTF Preflight",
            menu: &[],
            shortcut: None,
            params: r#"{"settings":{"widthMm":"number","heightMm":"number","ppi":300,"detailMm":0.5,"strokeMm":0.5,"gapMm":0.5,"lowAlphaPercent":2.5,"lanczos":false,"clipHdr":false,"trim":false,"paddingMm":0,"mirror":false}}"#,
            enabled: |s| s.active().map(|_| ()).ok_or_else(|| "No document open".into()),
            run: analyze,
            journal: false,
        },
        CommandSpec {
            id: "dtf.export",
            label: "Export DTF PNG",
            menu: &[],
            shortcut: None,
            params: r#"{"resultId":"integer","path":"PNG destination","overwrite":"boolean, optional"}"#,
            enabled: |s| s.dtf_prepared.as_ref().map(|_| ()).ok_or_else(|| "Run DTF preflight first".into()),
            run: export,
            journal: false,
        },
    ]
}
