use super::*;
use photocraft_color::{ColorMode, SampleType};
use photocraft_doc::{Artboard, Layer, Size};
use photocraft_geom::Rect;

fn session() -> Session {
    let mut s = Session::new();
    for name in ["Zulu.pcraft", "Alpha.pcraft"] {
        s.add_document(Document::new(name, Size::new(8, 8), ColorMode::Rgb, SampleType::U8), None);
    }
    s
}

fn request(s: &Session, separate: bool) -> Value {
    json!({"documents": s.documents().iter().rev().map(|st| json!({"document":st.doc.id.0})).collect::<Vec<_>>(),
        "mode": if separate { "separate" } else { "combined" }, "dir":"out", "path":"out.pdf"})
}

#[test]
fn ordered_snapshots_and_exports_preserve_document_identity_and_revisions() {
    let s = session();
    let before: Vec<_> = s.documents().iter().map(|st| (st.doc.clone(), st.path.clone(), st.revision, st.saved_revision)).collect();
    let active = s.active_index();
    let plan = prepare_with(&s, &request(&s, false), |_| Ok(false)).unwrap();
    assert_eq!(plan.outputs[0].sources[0].doc.name, "Alpha.pcraft");
    assert_eq!(plan.outputs[0].sources[1].doc.name, "Zulu.pcraft");
    let mut files = Vec::new();
    let reply = plan
        .write_with(&JobCtx::default(), |path, bytes| {
            assert!(bytes.starts_with(b"%PDF"));
            files.push(path.to_owned());
            Ok(())
        })
        .unwrap();
    assert_eq!(reply["pages"], 2);
    assert_eq!(files, ["out.pdf"]);
    assert_eq!(s.active_index(), active);
    for (st, old) in s.documents().iter().zip(before) {
        assert!(Arc::ptr_eq(&st.doc, &old.0));
        assert_eq!((st.path.clone(), st.revision, st.saved_revision), (old.1, old.2, old.3));
    }
}

#[test]
fn duplicate_names_and_occupied_targets_get_safe_suffixes() {
    let mut s = session();
    for st in &mut s.docs {
        Arc::make_mut(&mut st.doc).name = "CON.pcraft".into();
    }
    let plan = prepare_with(&s, &request(&s, true), |path| Ok(path.ends_with("CON_.pdf"))).unwrap();
    assert_eq!(plan.files(), ["out/CON_-2.pdf", "out/CON_-3.pdf"]);
    let mut p = request(&s, true);
    p["names"] = json!(["CON_-2.pdf", "CON_-3.pdf"]);
    assert!(prepare_with(&s, &p, |path| Ok(path.ends_with("CON_-2.pdf"))).is_err());
}

#[test]
fn split_artboards_use_board_names_and_keep_original_order() {
    let mut s = session();
    let st = s.active_mut().unwrap();
    let doc = Arc::make_mut(&mut st.doc);
    for name in ["Cover/Front", "Back"] {
        let mut layer = Layer::group(name, Vec::new());
        if let photocraft_doc::LayerContent::Group(group) = &mut layer.content {
            group.artboard = Some(Artboard::new(Rect::new(0, 0, 8, 8)));
        }
        doc.layers.push(layer);
    }
    let mut p = request(&s, true);
    p["documents"][0]["artboards"] = json!("separate");
    let plan = prepare_with(&s, &p, |_| Ok(false)).unwrap();
    assert_eq!(plan.files(), ["out/Cover_Front.pdf", "out/Back.pdf", "out/Zulu.pdf"]);
    assert_eq!(plan.pages(), 3);
    let mut written = Vec::new();
    let reply = plan
        .write_with(&JobCtx::default(), |path, bytes| {
            assert!(bytes.starts_with(b"%PDF"));
            written.push(path.to_string());
            Ok(())
        })
        .unwrap();
    assert_eq!(written, plan.files());
    assert_eq!(reply["pages"], 3);
    p["mode"] = json!("combined");
    let plan = prepare_with(&s, &p, |_| Ok(false)).unwrap();
    assert_eq!(plan.files(), ["out.pdf"]);
    assert_eq!(plan.pages(), 3);
    assert_eq!(plan.outputs[0].sources.len(), 2);
}

#[test]
fn invalid_selections_and_parameters_fail_before_any_write() {
    let s = session();
    let id = s.documents()[0].doc.id.0;
    for p in [
        json!({}),
        json!({"documents":[]}),
        json!({"documents":[{"document":u64::MAX}],"path":"a.pdf"}),
        json!({"documents":[{"document":id},{"document":id}],"path":"a.pdf"}),
        json!({"documents":[{"document":id}],"mode":4,"path":"a.pdf"}),
        json!({"documents":[{"document":id,"artboards":true}],"path":"a.pdf"}),
        json!({"documents":[{"document":id}],"path":"a.psd"}),
        json!({"documents":[{"document":id}],"mode":"separate","dir":"out","names":["../escape.pdf"]}),
    ] {
        assert!(prepare_with(&s, &p, |_| Ok(false)).is_err(), "{p}");
    }
}

#[test]
fn write_failure_names_the_failed_document_and_completed_files() {
    let s = session();
    let plan = prepare_with(&s, &request(&s, true), |_| Ok(false)).unwrap();
    let mut count = 0;
    let error = plan
        .write_with(&JobCtx::default(), |_, _| {
            count += 1;
            if count == 2 { Err(EngineError::Other("disk full".into())) } else { Ok(()) }
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("Zulu.pcraft") && error.contains("disk full") && error.contains("out/Alpha.pdf"), "{error}");
}

#[test]
fn cancellation_before_publication_writes_nothing() {
    let s = session();
    let plan = prepare_with(&s, &request(&s, false), |_| Ok(false)).unwrap();
    let ctx = JobCtx::default();
    ctx.cancel();
    let mut written = false;
    assert!(matches!(
        plan.write_with(&ctx, |_, _| {
            written = true;
            Ok(())
        }),
        Err(EngineError::Cancelled)
    ));
    assert!(!written);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn file_appearing_after_review_is_never_overwritten() {
    let s = session();
    let dir = tempfile::tempdir().unwrap();
    let mut p = request(&s, true);
    p["dir"] = json!(dir.path().to_string_lossy());
    let plan = prepare(&s, &p).unwrap();
    let files = plan.files();
    std::fs::write(&files[0], b"keep me").unwrap();
    assert!(plan.write_native(&JobCtx::default()).is_err());
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"keep me");
    assert!(!std::path::Path::new(&files[1]).exists());
}

#[test]
fn long_unicode_names_can_be_reviewed_and_case_equivalent_names_are_unique() {
    let mut s = session();
    for (st, name) in s.docs.iter_mut().zip(["σ.pcraft".into(), "ς.pcraft".into()]) {
        Arc::make_mut(&mut st.doc).name = name;
    }
    let plan = prepare_with(&s, &request(&s, true), |_| Ok(false)).unwrap();
    assert_eq!(plan.files(), ["out/ς.pdf", "out/σ-2.pdf"]);
    Arc::make_mut(&mut s.active_mut().unwrap().doc).name = format!("{}.pcraft", "🖼".repeat(100));
    let plan = prepare_with(&s, &request(&s, true), |_| Ok(false)).unwrap();
    let mut p = request(&s, true);
    p["names"] = json!(plan.files().iter().map(|f| std::path::Path::new(f).file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>());
    assert!(prepare_with(&s, &p, |_| Ok(false)).is_ok());
}
