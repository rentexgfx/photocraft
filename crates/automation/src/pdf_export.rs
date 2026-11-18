//! Direct PDF export uses capabilities; nested ambient file commands stay denied.
use crate::{AuthorizedWorkspace, AutomationError};
use photocraft_engine::{
    EngineError, Session,
    file_cmds::{PdfParams, pdf_export},
};
use serde_json::Value;

pub fn export_documents(session: &Session, workspace: &AuthorizedWorkspace, params: &Value) -> Result<Value, AutomationError> {
    if session.authorize.is_none() {
        return Err(AutomationError::BadRequest("PDF automation requires a guarded session".into()));
    }
    PdfParams::parse(params, pdf_export::COMMAND)?.unwrap_or_default().validate_automation()?;
    if params.get("mode").and_then(Value::as_str) == Some("separate") {
        let dir = params
            .get("dir")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| AutomationError::BadRequest("Separate PDFs need an output directory".into()))?;
        // Validate IDs, settings and names before creating an output directory.
        pdf_export::prepare_with(session, params, |_| Ok(false))?;
        let mut outputs = workspace.export_sequence(dir)?;
        let leaf = |path: &str| {
            std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).ok_or_else(|| EngineError::Other("Missing PDF filename".into()))
        };
        let plan = pdf_export::prepare_with(session, params, |path| outputs.exists(&leaf(path)?).map_err(|e| EngineError::Other(e.to_string())))?;
        let result = plan.write_with(&Default::default(), |path, bytes| {
            outputs.write(&leaf(path)?, bytes).map_err(|e| EngineError::Other(e.to_string()))?;
            // Retain completed files; a failed current file alone is cleaned up.
            outputs.commit();
            Ok(())
        });
        result.map_err(AutomationError::from)
    } else {
        let plan = pdf_export::prepare_with(session, params, |_| Ok(false))?;
        plan.write_with(&Default::default(), |path, bytes| workspace.write(path, bytes).map_err(|e| EngineError::Other(e.to_string())))
            .map_err(AutomationError::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Headless;
    use serde_json::json;

    #[test]
    fn workspace_export_renames_collisions_and_refuses_escape_and_profile_paths() {
        let base = std::env::temp_dir().join(format!("photocraft-pdf-workspace-{}", std::process::id()));
        let root = base.join("root");
        std::fs::create_dir_all(root.join("pdfs")).unwrap();
        std::fs::write(root.join("pdfs/Card.pdf"), b"existing").unwrap();
        let workspace = AuthorizedWorkspace::new(None, Some(&root)).unwrap();
        let mut h = Headless::with_workspace(workspace);
        h.command_run("file.new", json!({"width":8,"height":8,"name":"Card"})).unwrap();
        let id = h.session.active().unwrap().doc.id.0;
        let p = json!({"documents":[{"document":id}],"mode":"separate","dir":"pdfs"});
        let result = h.command_run(pdf_export::COMMAND, p.clone()).unwrap();
        assert_eq!(result["files"], json!(["pdfs/Card-2.pdf"]));
        assert_eq!(std::fs::read(root.join("pdfs/Card.pdf")).unwrap(), b"existing");
        assert!(std::fs::read(root.join("pdfs/Card-2.pdf")).unwrap().starts_with(b"%PDF"));
        let mut outside = p.clone();
        outside["dir"] = json!(base.join("escape").to_string_lossy());
        assert!(h.command_run(pdf_export::COMMAND, outside).is_err());
        assert!(!base.join("escape").exists());
        let mut profile = p.clone();
        profile["pdfDestinationProfile"] = json!("private.icc");
        assert!(h.command_run(pdf_export::COMMAND, profile).is_err());
        let combined = json!({"documents":[{"document":id}],"path":"combined.pdf"});
        h.command_run(pdf_export::COMMAND, combined).unwrap();
        assert!(std::fs::read(root.join("combined.pdf")).unwrap().starts_with(b"%PDF"));
        drop(h);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn no_write_authority_cannot_export_pdfs() {
        let mut h = Headless::new();
        h.command_run("file.new", json!({"width":8,"height":8})).unwrap();
        let id = h.session.active().unwrap().doc.id.0;
        assert!(h.command_run(pdf_export::COMMAND, json!({"documents":[{"document":id}],"path":"forbidden.pdf"})).is_err());
    }
}
