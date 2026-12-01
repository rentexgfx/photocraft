#![cfg(not(target_arch = "wasm32"))]

use photocraft_color::{ColorMode, SampleType};
use photocraft_doc::{Document, Layer, LayerContent, Size};
use photocraft_engine::{Session, dtf};
use photocraft_raster::Surface;
use serde_json::json;

fn artwork() -> Document {
    let mut doc = Document::new("DTF test", Size::new(16, 12), ColorMode::Rgb, SampleType::U16);
    doc.resolution_dpi = 150.0;
    let mut pixels = Surface::new(doc.pixel_format());
    for y in 2..8 {
        pixels.write_pixel(4, y, &[1.0, 0.0, 0.0, 1.0]);
        pixels.write_pixel(6, y, &[0.0, 0.0, 1.0, 0.6]);
    }
    doc.layers.push(Layer::new("Artwork", LayerContent::Raster(pixels)));
    doc
}

#[test]
fn command_exports_validated_png_without_document_or_history_changes() {
    let mut session = Session::new();
    session.add_document(artwork(), None);
    let initial = session.active().unwrap();
    let original = initial.doc.clone();
    let revision = initial.revision;
    let dirty = initial.is_dirty();
    let mut settings = dtf::Settings::for_document(&original);
    settings.trim = true;
    settings.mirror = true;
    let value = session.execute("dtf.analyze", json!({ "settings": settings })).unwrap();
    let id = value["resultId"].as_u64().unwrap();
    let ready = dtf::prepared(&session, id).unwrap();
    assert!(ready.output.size[0] < 32);
    assert_eq!(ready.output.pixels_per_metre, 11_811);
    assert!(ready.report.partial > 0);

    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("artwork.png");
    std::fs::write(&output, b"old destination").unwrap();
    let params = json!({ "resultId": id, "path": output });
    assert!(session.execute("dtf.export", params.clone()).is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"old destination");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

    let mut approved = params;
    approved["overwrite"] = json!(true);
    let result = session.execute("dtf.export", approved).unwrap();
    assert_eq!(result["validated"], true);
    let bytes = std::fs::read(&output).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    let new_path = dir.path().join("new.png");
    let fresh = session.execute("dtf.export", json!({"resultId": id, "path": new_path})).unwrap();
    assert_eq!(fresh["validated"], true);
    assert_eq!(std::fs::read(new_path).unwrap(), bytes);
    let final_state = session.active().unwrap();
    assert!(std::sync::Arc::ptr_eq(&original, &final_state.doc));
    assert_eq!(final_state.revision, revision);
    assert_eq!(final_state.is_dirty(), dirty);
}

#[test]
fn rejects_invalid_settings_and_wrong_color_profile() {
    let mut session = Session::new();
    let mut doc = artwork();
    doc.icc_profile = Some(std::sync::Arc::new(vec![7; 20]));
    session.add_document(doc, None);
    for params in [json!({ "settings": { "ppi": -1 } }), json!({ "settings": "bad" }), json!({})] {
        assert!(session.execute("dtf.analyze", params).is_err());
    }
}

#[test]
fn failed_staged_verification_preserves_the_previous_file_and_cleans_up() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("artwork.png");
    std::fs::write(&output, b"previous").unwrap();
    let fail = photocraft_format::atomic::atomic_write_verified(&output, true, &mut |writer| writer.write_all(b"corrupt"), &mut |temporary| {
        assert_eq!(std::fs::read(temporary).unwrap(), b"corrupt");
        Err(std::io::Error::other("expected validation failure"))
    });
    assert!(fail.is_err());
    assert_eq!(std::fs::read(&output).unwrap(), b"previous");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
