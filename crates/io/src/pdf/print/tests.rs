use super::*;
use photocraft_color::SampleType;
use photocraft_doc::{Artboard, ArtboardBackground, Fill, Group, Path, ShapeLayer, Size, Subpath, TextLayer};
use photocraft_raster::Surface;

fn document(mode: ColorMode, depth: SampleType) -> Document {
    let mut doc = Document::new("Čisti tisak & prozirnost", Size { width: 4, height: 2 }, mode, depth);
    doc.resolution_dpi = 300.0;
    let mut surface = Surface::new(doc.pixel_format());
    let pixel = match mode {
        ColorMode::Cmyk => vec![1.0, 0.0, 0.0, 0.0, 0.5],
        ColorMode::Grayscale => vec![0.25, 0.5],
        _ => vec![1.0, 0.0, 0.0, 0.5],
    };
    surface.write_region(Rect::new(0, 0, 1, 1), &pixel);
    doc.layers.push(Layer::new("Pixels", LayerContent::Raster(surface)));
    doc
}

fn parsed(doc: &Document, options: &PdfOptions) -> (lopdf::Document, ExportResult) {
    let result = export(doc, options, true, None, &Interrupt::NONE).unwrap();
    (lopdf::Document::load_mem(&result.bytes).unwrap(), result)
}

fn main_image(pdf: &lopdf::Document) -> &lopdf::Stream {
    pdf.objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .find(|s| {
            s.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|name| name == b"Image")
                && s.dict.get(b"ColorSpace").and_then(lopdf::Object::as_array).is_ok()
        })
        .unwrap()
}

fn shape() -> Layer {
    Layer::new(
        "Vector",
        LayerContent::Shape(ShapeLayer {
            path: Path::new(vec![Subpath::polygon(&[(0.0, 0.0), (3.0, 0.0), (3.0, 1.0)])]),
            fill: Some(Fill::Solid(photocraft_color::Color::rgb(0.0, 1.0, 0.0))),
            ..Default::default()
        }),
    )
}

#[test]
fn transparency_survives_all_three_color_modes_and_source_depths() {
    for mode in [ColorMode::Rgb, ColorMode::Cmyk, ColorMode::Grayscale] {
        for depth in [SampleType::U8, SampleType::U16, SampleType::F32] {
            let doc = document(mode, depth);
            let (pdf, _) = parsed(&doc, &PdfOptions::default());
            let image = main_image(&pdf);
            let mask = pdf.get_object(image.dict.get(b"SMask").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
            assert_eq!(mask.decompressed_content().unwrap(), vec![128, 0, 0, 0, 0, 0, 0, 0], "{mode:?}/{depth:?}");
            let pixels = image.decompressed_content().unwrap();
            assert_eq!(pixels[0], if mode == ColorMode::Grayscale { 64 } else { 255 });
            assert_eq!(doc.layers.len(), 1);
            assert!(doc.icc_profile.is_none());
        }
    }
}

#[test]
fn flattening_uses_white_paper_and_never_leaves_an_alpha_mask() {
    for mode in [ColorMode::Rgb, ColorMode::Cmyk, ColorMode::Grayscale] {
        let (pdf, _) = parsed(&document(mode, SampleType::F32), &PdfOptions { transparency: false, ..Default::default() });
        let image = main_image(&pdf);
        assert!(!image.dict.has(b"SMask"));
        let pixels = image.decompressed_content().unwrap();
        if mode == ColorMode::Rgb {
            assert_eq!(&pixels[..3], &[255, 128, 128]);
        }
        if mode == ColorMode::Cmyk {
            assert_eq!(&pixels[..4], &[128, 0, 0, 0]);
        }
        if mode == ColorMode::Grayscale {
            assert_eq!(pixels[0], 159);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn pdf_round_trip_keeps_clear_areas_partial_alpha_and_white_artwork() {
    let mut doc = Document::new("Print design", Size::new(80, 64), ColorMode::Rgb, SampleType::U8);
    doc.resolution_dpi = 72.0;
    let mut artwork = Surface::new(doc.pixel_format());
    artwork.fill_rect(Rect::new(16, 16, 64, 48), &[1.0, 0.0, 0.0, 1.0]);
    artwork.fill_rect(Rect::new(32, 24, 48, 40), &[0.0; 4]);
    artwork.fill_rect(Rect::new(8, 16, 16, 48), &[1.0, 0.0, 0.0, 0.5]);
    artwork.fill_rect(Rect::new(52, 24, 60, 40), &[1.0; 4]);
    doc.layers.push(Layer::new("Artwork", LayerContent::Raster(artwork)));

    for standard in [PdfStandard::None, PdfStandard::X4] {
        for transparency in [true, false] {
            let output_profile = (standard == PdfStandard::X4).then(|| Builtin::CoatedCmyk.profile().to_bytes());
            let options = PdfOptions { standard, output_profile, transparency, ..Default::default() };
            let (pdf, result) = parsed(&doc, &options);
            let content = pdf.get_page_content(pdf.get_pages()[&1]).unwrap();
            assert_eq!(content.starts_with(b"q 1 g 0 0 80.00 64.00 re f Q\n"), !transparency);

            let import = crate::ImportOptions { pdf_dpi: 72.0, ..Default::default() };
            let imported = crate::import_with_options_and_interrupt("shirt.pdf", &result.bytes, &import, &Interrupt::NONE).unwrap().document;
            assert_eq!(imported.size, doc.size);
            let surface = photocraft_compose::flatten_to_surface(&imported, imported.pixel_format(), None);
            let pixel = |x, y| {
                let mut rgba = [[0; 4]; 1];
                surface.read_rgba8_into(Rect::from_xywh(x, y, 1, 1), &mut rgba);
                rgba[0]
            };
            assert_eq!(pixel(56, 32), [255; 4], "white artwork stays opaque");
            if transparency {
                assert_eq!(pixel(4, 4)[3], 0, "clear margin");
                assert_eq!(pixel(40, 32)[3], 0, "clear hole");
                let edge = pixel(12, 32);
                assert!(edge[0] > 245 && (120..=136).contains(&edge[3]), "straight red at half opacity: {edge:?}");
            } else {
                assert_eq!(pixel(4, 4), [255; 4], "white margin");
                assert_eq!(pixel(40, 32), [255; 4], "white hole");
            }
        }
    }
}

#[test]
fn destination_conversion_changes_samples_and_preserves_document() {
    let doc = document(ColorMode::Rgb, SampleType::F32);
    let dst = Builtin::SGray.profile();
    let (pdf, _) = parsed(&doc, &PdfOptions { color_mode: Some(ColorMode::Grayscale), destination_profile: Some(dst.to_bytes()), ..Default::default() });
    let image = main_image(&pdf);
    let pixels = image.decompressed_content().unwrap();
    let mut expected = [0.0; 4];
    Transform::new(Builtin::Srgb.profile(), dst, Intent::RelativeColorimetric, true).unwrap().eval(&[1.0, 0.0, 0.0], &mut expected).unwrap();
    assert_eq!(pixels.len(), 8);
    assert_eq!(pixels[0], (expected[0] * 255.0).round() as u8);
    assert_eq!(doc.mode, ColorMode::Rgb);
    assert!(doc.icc_profile.is_none());
}

#[test]
fn cmyk_separation_changes_are_not_mistaken_for_identical_profiles() {
    let source = Builtin::CoatedCmyk.profile();
    let mut destination = (*source).clone();
    for lut in destination.b2a.iter_mut().flatten() {
        let curves = lut
            .stages
            .iter_mut()
            .rev()
            .find_map(|stage| match stage {
                craft_cms::pipeline::Stage::Curves(curves) if curves.len() == 4 => Some(curves),
                _ => None,
            })
            .unwrap();
        *curves = vec![craft_cms::Curve::Gamma(2.0); 4];
    }
    let destination = destination.with_encoded_bytes();
    assert!(source.same_colors(&destination));
    assert!(!source.same_bytes(&destination));
    let mut doc = document(ColorMode::Cmyk, SampleType::F32);
    doc.icc_profile = Some(source.to_bytes());
    let input = [0.3, 0.2, 0.1, 0.4];
    if let LayerContent::Raster(surface) = &mut doc.layers[0].content {
        surface.write_region(Rect::new(0, 0, 1, 1), &[0.3, 0.2, 0.1, 0.4, 1.0]);
    }
    let mut expected = [0.0; 4];
    Transform::new(source, &destination, Intent::RelativeColorimetric, true).unwrap().eval(&input, &mut expected).unwrap();
    let (pdf, _) = parsed(&doc, &PdfOptions { destination_profile: Some(destination.to_bytes()), ..Default::default() });
    let pixels = main_image(&pdf).decompressed_content().unwrap();
    let expected: Vec<u8> = expected.iter().map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8).collect();
    assert_eq!(&pixels[..4], expected);
    assert_ne!(expected, input.map(|v| (v * 255.0).round() as u8));
}

#[test]
fn transparency_is_flattened_in_source_space_before_cmyk_conversion() {
    let doc = document(ColorMode::Rgb, SampleType::F32);
    let options = PdfOptions { color_mode: Some(ColorMode::Cmyk), transparency: false, ..Default::default() };
    let (pdf, _) = parsed(&doc, &options);
    let samples = main_image(&pdf).decompressed_content().unwrap();
    let mut expected = [0.0; 4];
    Transform::new(Builtin::Srgb.profile(), Builtin::CoatedCmyk.profile(), Intent::RelativeColorimetric, true)
        .unwrap()
        .eval(&[1.0, 0.5, 0.5], &mut expected)
        .unwrap();
    assert_eq!(&samples[..4], &expected.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
    assert_eq!(&samples[4..8], &[0, 0, 0, 0]);
}

#[test]
fn icc_vectors_and_text_remain_paths_without_font_resources() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    doc.icc_profile = Some(Builtin::Srgb.profile().to_bytes());
    doc.layers.push(shape());
    doc.layers.push(Layer::new("Type", LayerContent::Text(TextLayer { text: "PDF ĆČŠ".into(), ..Default::default() })));
    let (pdf, result) = parsed(&doc, &PdfOptions::default());
    let page_id = pdf.get_pages()[&1];
    let content = String::from_utf8(pdf.get_page_content(page_id).unwrap()).unwrap();
    assert!(content.contains("0 1 0 rg"));
    assert!(content.contains("h\nf"));
    assert!(!content.contains("BT"));
    let page = pdf.get_object(page_id).unwrap().as_dict().unwrap();
    let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
    assert!(!resources.has(b"Font"));
    assert!(resources.get(b"ColorSpace").unwrap().as_dict().unwrap().has(b"DefaultRGB"));
    assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector")));
    let (_, without) = parsed(&doc, &PdfOptions { vectors: false, ..Default::default() });
    let without = lopdf::Document::load_mem(&without.bytes).unwrap();
    assert!(!String::from_utf8(without.get_page_content(without.get_pages()[&1]).unwrap()).unwrap().contains("0 1 0 rg"));
}

#[test]
fn unsupported_effects_are_warned_and_kept_in_the_composite() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    let mut vector = shape();
    vector.blend = BlendMode::Multiply;
    doc.layers.push(vector);
    let (_, result) = parsed(&doc, &PdfOptions::default());
    assert!(result.warnings.iter().any(|w| w.contains("rasterized vector/text") && w.contains("Vector")));
}

#[test]
fn vector_raster_vector_stack_keeps_paths_and_raster_alpha_in_paint_order() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    let pixels = doc.layers.remove(0);
    let mut upper = shape();
    upper.name = "Upper".into();
    if let LayerContent::Shape(layer) = &mut upper.content {
        layer.fill = Some(Fill::Solid(photocraft_color::Color::rgb(0.0, 0.0, 1.0)));
    }
    doc.layers = vec![shape(), pixels, upper];
    let (pdf, result) = parsed(&doc, &PdfOptions::default());
    let page_id = pdf.get_pages()[&1];
    let content = String::from_utf8(pdf.get_page_content(page_id).unwrap()).unwrap();
    let green = content.find("0 1 0 rg").unwrap();
    let image = content.find("/Raster0 Do").unwrap();
    let blue = content.find("0 0 1 rg").unwrap();
    assert!(green < image && image < blue, "{content}");
    let resources = pdf.get_object(page_id).unwrap().as_dict().unwrap().get(b"Resources").unwrap().as_dict().unwrap();
    let raster =
        pdf.get_object(resources.get(b"XObject").unwrap().as_dict().unwrap().get(b"Raster0").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let mask = pdf.get_object(raster.dict.get(b"SMask").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    assert_eq!(mask.decompressed_content().unwrap()[0], 128);
    assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector/text")));
    let (flat, result) = parsed(&doc, &PdfOptions { transparency: false, ..Default::default() });
    assert!(!String::from_utf8(flat.get_page_content(flat.get_pages()[&1]).unwrap()).unwrap().contains("/Raster0"));
    assert!(result.warnings.iter().any(|w| w.contains("rasterized vector/text")));
}

#[test]
fn x4_has_an_output_intent_trim_metadata_and_live_transparency() {
    let doc = document(ColorMode::Rgb, SampleType::F32);
    let (pdf, result) =
        parsed(&doc, &PdfOptions { standard: PdfStandard::X4, output_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()), ..Default::default() });
    assert_eq!(pdf.version, "1.6");
    let root = pdf.catalog().unwrap();
    let intents = root.get(b"OutputIntents").unwrap().as_array().unwrap();
    assert_eq!(intents.len(), 1);
    let intent = pdf.get_object(intents[0].as_reference().unwrap()).unwrap().as_dict().unwrap();
    assert_eq!(intent.get(b"S").unwrap().as_name().unwrap(), b"GTS_PDFX");
    let page = pdf.get_object(pdf.get_pages()[&1]).unwrap().as_dict().unwrap();
    assert_eq!(page.get(b"MediaBox").unwrap(), page.get(b"TrimBox").unwrap());
    assert!(main_image(&pdf).dict.has(b"SMask"));
    assert!(!pdf.objects.values().any(|o| o.as_dict().is_ok_and(|d| d.get(b"Type").and_then(lopdf::Object::as_name).is_ok_and(|name| name == b"Font"))));
    let metadata = pdf.get_object(root.get(b"Metadata").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let xmp = String::from_utf8(metadata.content.clone()).unwrap();
    assert!(xmp.contains("PDF/X-4"));
    assert!(xmp.contains("Čisti tisak &amp; prozirnost"));
    assert!(craft_xml::Options { strict: true, ..Default::default() }.parse(xmp.as_bytes()).is_ok());
    assert!(result.warnings.iter().any(|w| w.contains("preflight")));
}

#[test]
fn xmp_replaces_stale_claims_but_preserves_other_rdf_and_aliases() {
    let old = "<x:xmpmeta xmlns:x='adobe:ns:meta/'><r:RDF xmlns:r='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><r:Description xmlns:old='http://www.npes.org/pdfx/ns/id/' old:GTS_PDFXVersion='PDF/X-1a' xmlns:dc='http://purl.org/dc/elements/1.1/'><dc:title>Old</dc:title><dc:creator>Public author</dc:creator></r:Description><r:Description xmlns:pcsp='https://example.test/spot'><pcsp:plates>kept</pcsp:plates></r:Description></r:RDF></x:xmpmeta>";
    let packet = xmp("New <title>", "2026-11-16T12:00:00+00:00", "uuid:12345678-1234-1234-1234-123456789012", Some(old)).unwrap();
    assert!(!packet.contains("PDF/X-1a"));
    assert!(!packet.contains(">Old<"));
    assert!(packet.contains("<dc:creator>Public author</dc:creator>"));
    assert!(packet.contains("<pcsp:plates>kept</pcsp:plates>"));
    assert!(packet.contains("New &lt;title&gt;"));
    assert!(craft_xml::Options { strict: true, ..Default::default() }.parse(packet.as_bytes()).is_ok());
}

#[test]
fn downsampling_changes_raster_dimensions_but_not_page_or_vectors() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    doc.layers.push(shape());
    let (full, _) = parsed(&doc, &PdfOptions::default());
    let (small, _) = parsed(&doc, &PdfOptions { raster_ppi: Some(150.0), ..Default::default() });
    assert_eq!(main_image(&small).dict.get(b"Width").unwrap().as_i64().unwrap(), 2);
    assert_eq!(main_image(&small).dict.get(b"Height").unwrap().as_i64().unwrap(), 1);
    let full_page = full.get_object(full.get_pages()[&1]).unwrap().as_dict().unwrap();
    let small_page = small.get_object(small.get_pages()[&1]).unwrap().as_dict().unwrap();
    assert_eq!(full_page.get(b"MediaBox").unwrap(), small_page.get(b"MediaBox").unwrap());
    assert!(String::from_utf8(small.get_page_content(small.get_pages()[&1]).unwrap()).unwrap().contains("0 1 0 rg"));
    let (not_larger, _) = parsed(&doc, &PdfOptions { raster_ppi: Some(600.0), ..Default::default() });
    assert_eq!(main_image(&not_larger).dict.get(b"Width").unwrap().as_i64().unwrap(), 4);
}

#[test]
fn invalid_settings_large_inputs_and_cancellation_fail_before_writing() {
    let doc = document(ColorMode::Rgb, SampleType::F32);
    for options in [
        PdfOptions { standard: PdfStandard::X4, ..Default::default() },
        PdfOptions { standard: PdfStandard::X4, output_profile: Some(Builtin::Srgb.profile().to_bytes()), ..Default::default() },
        PdfOptions { destination_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()), ..Default::default() },
        PdfOptions { raster_ppi: Some(f32::NAN), ..Default::default() },
    ] {
        assert!(export(&doc, &options, true, None, &Interrupt::NONE).is_err());
    }
    let mut large = doc.clone();
    large.size = Size { width: 100_000, height: 100_000 };
    assert!(export(&large, &PdfOptions::default(), true, None, &Interrupt::NONE).is_err());
    let mut invalid = doc;
    invalid.resolution_dpi = f32::NAN;
    assert!(export(&invalid, &PdfOptions::default(), true, None, &Interrupt::NONE).is_err());
    let ctl = Interrupt::cancel_only(&|| true);
    assert!(matches!(export(&invalid, &PdfOptions::default(), true, None, &ctl), Err(IoError::Cancelled)));
}

#[test]
fn artboard_pages_keep_top_vectors_and_names() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    doc.layers.clear();
    let blue = ArtboardBackground::Custom(photocraft_color::Color::rgb(0.0, 0.0, 1.0));
    for (x, name, background) in [(0, "First", ArtboardBackground::Transparent), (8, "Second", blue)] {
        let mut board = Artboard::new(Rect::from_xywh(x, 0, 4, 2));
        board.background = background;
        let mut layer = Layer::group(name, vec![shape()]);
        if let LayerContent::Group(Group { artboard, .. }) = &mut layer.content {
            *artboard = Some(board);
        }
        doc.layers.push(layer);
    }
    let (pdf, _) = parsed(&doc, &PdfOptions::default());
    assert_eq!(pdf.get_pages().len(), 2);
    for (number, id) in pdf.get_pages() {
        let content = String::from_utf8(pdf.get_page_content(id).unwrap()).unwrap();
        assert!(content.contains("0 1 0 rg"));
        assert!(!content.starts_with("q 1 g"));
        let page = pdf.get_object(id).unwrap().as_dict().unwrap();
        let resources = page.get(b"Resources").unwrap().as_dict().unwrap();
        let images = resources.get(b"XObject").unwrap().as_dict().unwrap();
        let image = pdf.get_object(images.get(b"Im0").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
        if number == 1 {
            // Extracted vectors must not also be painted inside the raster artboard group.
            let mask = pdf.get_object(image.dict.get(b"SMask").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
            assert!(mask.decompressed_content().unwrap().iter().all(|a| *a == 0));
        } else {
            assert!(!image.dict.has(b"SMask"));
            assert_eq!(&image.decompressed_content().unwrap()[..3], &[0, 0, 255]);
        }
    }
    assert!(pdf.catalog().unwrap().has(b"PageLabels"));
}

#[test]
fn ordinary_nested_groups_keep_shapes_and_text_vectors_without_changing_the_master() {
    for blend in [BlendMode::PassThrough, BlendMode::Normal] {
        let mut doc = document(ColorMode::Rgb, SampleType::F32);
        doc.icc_profile = Some(Builtin::Srgb.profile().to_bytes());
        let text = Layer::new("Heading", LayerContent::Text(TextLayer { text: "PRINT".into(), ..Default::default() }));
        let mut root = Layer::group("Layout", vec![Layer::group("Rules", vec![shape()]), doc.layers.remove(0), Layer::group("Type", vec![text])]);
        root.blend = blend;
        doc.layers = vec![root];
        let original = doc.clone();
        let (pdf, result) = parsed(&doc, &PdfOptions::default());
        let content = String::from_utf8(pdf.get_page_content(pdf.get_pages()[&1]).unwrap()).unwrap();
        assert!(content.contains("0 1 0 rg"), "{blend:?}: {content}");
        assert!(content.contains("/Raster0 Do"));
        assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector/text")), "{:?}", result.warnings);
        assert_eq!(doc, original);
        let flat = paint_document(&doc).unwrap();
        assert!(matches!(&flat.layers[2].content, LayerContent::Text(_)));
    }
}

#[test]
fn masked_or_isolated_groups_keep_their_compositing_boundary() {
    for blend in [BlendMode::PassThrough, BlendMode::Normal] {
        let mut doc = document(ColorMode::Rgb, SampleType::F32);
        let mut root = Layer::group("Faded group", vec![shape()]);
        root.blend = blend;
        root.opacity = 0.5;
        doc.layers = vec![root];
        assert!(matches!(paint_document(&doc).unwrap(), Cow::Borrowed(_)));
        let (_, result) = parsed(&doc, &PdfOptions::default());
        assert!(result.warnings.iter().any(|w| w.contains("rasterized vector/text")));
    }
    let mut multiply = shape();
    multiply.blend = BlendMode::Multiply;
    let mut isolated = Layer::group("Isolated", vec![multiply]);
    isolated.blend = BlendMode::Normal;
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    doc.layers = vec![isolated];
    assert!(matches!(paint_document(&doc).unwrap(), Cow::Borrowed(_)));
}

#[test]
fn normal_groups_promote_without_changing_the_composited_pixels_and_hidden_children_stay_hidden() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    let mut hidden = Layer::group("Hidden", vec![shape()]);
    hidden.visible = false;
    let mut cached_shape = shape();
    if let LayerContent::Shape(shape) = &mut cached_shape.content {
        shape.cache = Some(photocraft_vector::render_shape(shape, doc.pixel_format(), doc.bounds()));
    }
    let mut group = Layer::group("Normal group", vec![cached_shape, hidden, doc.layers.remove(0)]);
    group.blend = BlendMode::Normal;
    doc.layers = vec![group];
    let flat = paint_document(&doc).unwrap();
    let composite = |d| {
        photocraft_compose::composite_to_surface_with_interrupt(d, doc.bounds(), doc.pixel_format(), None, &Interrupt::NONE).unwrap().read_region(doc.bounds())
    };
    assert_eq!(composite(&doc), composite(&flat));
    assert!(flat.layers.iter().any(|layer| layer.name == "Hidden" && !layer.visible));
}

#[test]
fn groups_used_as_clipping_bases_or_with_clipped_children_are_not_promoted() {
    for blend in [BlendMode::PassThrough, BlendMode::Normal] {
        let mut doc = document(ColorMode::Rgb, SampleType::F32);
        let rectangle = |name, rect, pixel: &[f32]| {
            let mut surface = Surface::new(doc.pixel_format());
            surface.fill_rect(rect, pixel);
            Layer::new(name, LayerContent::Raster(surface))
        };
        let left = rectangle("Left", Rect::new(0, 0, 2, 2), &[1.0, 0.0, 0.0, 1.0]);
        let right = rectangle("Right", Rect::new(2, 0, 4, 2), &[0.0, 1.0, 0.0, 1.0]);
        let mut group = Layer::group("Clipping base", vec![left, right]);
        group.blend = blend;
        let mut clipped = rectangle("Clipped", doc.bounds(), &[0.0, 0.0, 1.0, 1.0]);
        clipped.clipped = true;
        doc.layers = vec![group.clone(), clipped.clone()];
        assert!(matches!(paint_document(&doc).unwrap(), Cow::Borrowed(_)));
        let pixels = photocraft_compose::composite_to_surface_with_interrupt(&doc, doc.bounds(), doc.pixel_format(), None, &Interrupt::NONE)
            .unwrap()
            .read_region(doc.bounds());
        assert!(pixels.chunks(4).all(|pixel| pixel == [0.0, 0.0, 1.0, 1.0]));
        group.children_mut().unwrap().insert(0, clipped);
        doc.layers = vec![group];
        assert!(matches!(paint_document(&doc).unwrap(), Cow::Borrowed(_)));
    }
}

#[test]
fn an_independently_rasterized_shape_does_not_block_vectors_below_it() {
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    let mut faded = shape();
    faded.name = "Faded rule".into();
    if let LayerContent::Shape(shape) = &mut faded.content {
        shape.feather = 1.0;
    }
    doc.layers = vec![shape(), faded];
    let (pdf, result) = parsed(&doc, &PdfOptions::default());
    let content = String::from_utf8(pdf.get_page_content(pdf.get_pages()[&1]).unwrap()).unwrap();
    assert!(content.find("0 1 0 rg").unwrap() < content.find("/Raster0 Do").unwrap());
    let warning = result.warnings.iter().find(|w| w.contains("rasterized vector/text")).unwrap();
    assert!(warning.contains("Faded rule"));
    assert!(!warning.contains(": Vector"));
}

#[test]
fn band_boundaries_preserve_samples_at_every_depth_and_color_mode() {
    for mode in [ColorMode::Rgb, ColorMode::Grayscale, ColorMode::Cmyk] {
        for depth in [SampleType::U8, SampleType::U16, SampleType::F32] {
            let mut doc = Document::new("Banded samples", Size { width: 129, height: 131 }, mode, depth);
            let mut surface = Surface::new(doc.pixel_format());
            let mut values = Vec::new();
            for y in 0..131 {
                for x in 0..129 {
                    let v = if (x + y) % 2 == 0 { 0.25 } else { 0.75 };
                    values.extend(std::iter::repeat_n(v, mode.color_channels()));
                    values.push(if y % 3 == 0 { 0.5 } else { 0.25 });
                }
            }
            surface.write_region(doc.bounds(), &values);
            doc.layers.push(Layer::new("Image", LayerContent::Raster(surface)));
            let reference = photocraft_compose::composite_to_surface_with_interrupt(&doc, doc.bounds(), doc.pixel_format(), None, &Interrupt::NONE)
                .unwrap()
                .read_region(doc.bounds());
            let (pdf, _) = parsed(&doc, &PdfOptions::default());
            let image = main_image(&pdf);
            let expected: Vec<_> =
                reference.chunks(doc.pixel_format().channels()).flat_map(|p| p[..mode.color_channels()].iter().map(|v| (v * 255.0).round() as u8)).collect();
            assert_eq!(image.decompressed_content().unwrap(), expected, "{mode:?}/{depth:?}");
            let mask = pdf.get_object(image.dict.get(b"SMask").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
            let expected: Vec<_> = reference.chunks(doc.pixel_format().channels()).map(|p| (p.last().unwrap() * 255.0).round() as u8).collect();
            assert_eq!(mask.decompressed_content().unwrap(), expected, "{mode:?}/{depth:?}");
        }
    }
}

#[test]
fn wide_bands_keep_feathered_mask_edges_identical_to_the_full_composite() {
    let mut doc = Document::new("Masked bands", Size { width: 8192, height: 131 }, ColorMode::Rgb, SampleType::F32);
    let mut layer = Layer::new("Image", LayerContent::Raster(Surface::with_default(doc.pixel_format(), &[0.25, 0.5, 0.75, 1.0])));
    let mut mask = photocraft_doc::LayerMask::hide_all();
    mask.surface.fill_rect(Rect::new(0, 35, 8192, 95), &[1.0]);
    mask.feather = 5.0;
    layer.mask = Some(mask);
    doc.layers.push(layer);
    let reference = photocraft_compose::composite_to_surface_with_interrupt(&doc, doc.bounds(), doc.pixel_format(), None, &Interrupt::NONE)
        .unwrap()
        .read_region(doc.bounds());
    let (pdf, _) = parsed(&doc, &PdfOptions::default());
    let image = main_image(&pdf);
    let expected: Vec<_> = reference.chunks(4).flat_map(|p| p[..3].iter().map(|v| (v * 255.0).round() as u8)).collect();
    assert_eq!(image.decompressed_content().unwrap(), expected);
    let mask = pdf.get_object(image.dict.get(b"SMask").unwrap().as_reference().unwrap()).unwrap().as_stream().unwrap();
    let expected: Vec<_> = reference.chunks(4).map(|p| (p[3] * 255.0).round() as u8).collect();
    assert_eq!(mask.decompressed_content().unwrap(), expected);
}

#[test]
fn deep_opaque_groups_are_rejected_before_recursive_cloning() {
    let mut layer = shape();
    for _ in 0..=photocraft_doc::MAX_GROUP_DEPTH {
        layer = Layer::group("Group", vec![layer]);
    }
    layer.opacity = 0.5;
    let mut doc = document(ColorMode::Rgb, SampleType::F32);
    doc.layers = vec![layer];
    assert!(export(&doc, &PdfOptions::default(), true, None, &Interrupt::NONE).unwrap_err().to_string().contains("nesting limit"));
}

#[test]
fn native_48mp_export_uses_available_memory_instead_of_a_fixed_2gib_guard() {
    if cfg!(target_arch = "wasm32") {
        return;
    }
    crate::memory::with_mock_memory(crate::memory::MemorySnapshot { available_ram: Some(16 << 30), ..crate::memory::MemorySnapshot::UNKNOWN }, || {
        let mut doc = Document::new("48 MP print", Size { width: 8000, height: 6000 }, ColorMode::Rgb, SampleType::F32);
        doc.layers.push(Layer::new("Image", LayerContent::Raster(Surface::with_default(doc.pixel_format(), &[0.25, 0.5, 0.75, 0.5]))));
        let (pdf, _) = parsed(&doc, &PdfOptions::default());
        let image = main_image(&pdf);
        assert_eq!(image.dict.get(b"Width").unwrap().as_i64().unwrap(), 8000);
        assert_eq!(image.dict.get(b"Height").unwrap().as_i64().unwrap(), 6000);
    });
    crate::memory::with_mock_memory(crate::memory::MemorySnapshot { available_ram: Some(0), ..crate::memory::MemorySnapshot::UNKNOWN }, || {
        let error = export(&document(ColorMode::Rgb, SampleType::F32), &PdfOptions::default(), true, None, &Interrupt::NONE).unwrap_err().to_string();
        assert!(error.contains("safe memory budget"), "{error}");
    });
}

#[test]
#[ignore = "manual independent-reader fixtures and 24 MP export timing"]
fn independent_reader_fixtures_and_24mp_timing() {
    let dir = std::env::var_os("PHOTOCRAFT_PDF_FIXTURES").map(std::path::PathBuf::from).unwrap_or_else(|| "target/pdf-print/fixtures".into());
    std::fs::create_dir_all(&dir).unwrap();
    let mut doc = Document::new("PhotoCraft print fixture", Size { width: 600, height: 400 }, ColorMode::Rgb, SampleType::F32);
    doc.resolution_dpi = 300.0;
    doc.icc_profile = Some(Builtin::Srgb.profile().to_bytes());
    let rectangle = |name: &str, points: &[(f64, f64)], color, clip| {
        let mut shape = ShapeLayer { path: Path::new(vec![Subpath::polygon(points)]), fill: Some(Fill::Solid(color)), ..Default::default() };
        // The compositor consumes the same shape cache maintained by the editor.
        shape.cache = Some(photocraft_vector::render_shape(&shape, PixelFormat::new(ColorMode::Rgb, SampleType::F32, true), clip));
        Layer::new(name, LayerContent::Shape(shape))
    };
    doc.layers.push(rectangle(
        "Lower vector",
        &[(20.0, 20.0), (580.0, 20.0), (580.0, 380.0), (20.0, 380.0)],
        photocraft_color::Color::rgb(0.2, 0.8, 0.3),
        doc.bounds(),
    ));
    let mut raster = Surface::new(doc.pixel_format());
    let pixels: Vec<f32> =
        (0..400).flat_map(|y| (0..600).flat_map(move |x| [0.9, 0.2 + y as f32 / 800.0, 0.3 + x as f32 / 1000.0, 0.15 + x as f32 / 1000.0])).collect();
    raster.write_region(doc.bounds(), &pixels);
    doc.layers.push(Layer::new("Synthetic transparent image", LayerContent::Raster(raster)));
    doc.layers.push(rectangle(
        "Upper vector",
        &[(400.0, 250.0), (550.0, 250.0), (550.0, 350.0), (400.0, 350.0)],
        photocraft_color::Color::rgb(0.1, 0.2, 0.9),
        doc.bounds(),
    ));
    doc.layers.push(Layer::new(
        "Type",
        LayerContent::Text(TextLayer {
            text: "PhotoCraft PDF".into(),
            size_pt: 16.0,
            transform: photocraft_geom::Affine::translate(35.0, 110.0),
            ..Default::default()
        }),
    ));
    doc.layers = vec![Layer::group("Layout", std::mem::take(&mut doc.layers))];
    for (name, mode) in [("rgb", ColorMode::Rgb), ("gray", ColorMode::Grayscale), ("cmyk", ColorMode::Cmyk)] {
        let options = PdfOptions {
            standard: PdfStandard::X4,
            color_mode: Some(mode),
            output_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()),
            ..Default::default()
        };
        let result = export(&doc, &options, true, None, &Interrupt::NONE).unwrap();
        if name == "rgb" {
            assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector/text")), "{:?}", result.warnings);
        }
        assert!(lopdf::Document::load_mem(&result.bytes).is_ok());
        std::fs::write(dir.join(format!("print-{name}.pdf")), result.bytes).unwrap();
    }
    let mut large = Document::new("24 MP synthetic print benchmark", Size { width: 6000, height: 4000 }, ColorMode::Rgb, SampleType::F32);
    large.resolution_dpi = 300.0;
    large.layers.push(Layer::new("Uniform synthetic image", LayerContent::Raster(Surface::with_default(large.pixel_format(), &[0.2, 0.4, 0.6, 0.5]))));
    large.layers.push(rectangle("Vector", &[(0.0, 0.0), (3000.0, 0.0), (3000.0, 2000.0)], photocraft_color::Color::rgb(1.0, 0.0, 0.0), large.bounds()));
    let start = std::time::Instant::now();
    let legacy = super::super::export(&large, true, &Interrupt::NONE).unwrap();
    println!("24 MP legacy opaque PDF baseline: {:?}, {} bytes", start.elapsed(), legacy.bytes.len());
    drop(legacy);
    let options = PdfOptions { standard: PdfStandard::X4, output_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()), ..Default::default() };
    let start = std::time::Instant::now();
    let result = export(&large, &options, true, None, &Interrupt::NONE).unwrap();
    println!(
        "24 MP synthetic transparent PDF/X-4 export: {:?}, {} bytes (composition, encoding and serialization; excludes disk write)",
        start.elapsed(),
        result.bytes.len()
    );
    std::fs::write(dir.join("print-24mp.pdf"), result.bytes).unwrap();
    large.size = Size { width: 8000, height: 6000 };
    let start = std::time::Instant::now();
    let result = export(&large, &options, true, None, &Interrupt::NONE).unwrap();
    println!("48 MP banded PDF/X-4 export: {:?}, {} bytes", start.elapsed(), result.bytes.len());
    std::fs::write(dir.join("print-48mp.pdf"), result.bytes).unwrap();
}

#[test]
fn combined_documents_keep_order_page_sizes_depths_and_page_color_spaces() {
    let mut rgb = document(ColorMode::Rgb, SampleType::U8);
    rgb.resolution_dpi = 72.0;
    let mut gray = document(ColorMode::Grayscale, SampleType::U16);
    gray.size = Size::new(8, 4);
    gray.resolution_dpi = 144.0;
    let mut cmyk = document(ColorMode::Cmyk, SampleType::F32);
    cmyk.size = Size::new(12, 6);
    cmyk.resolution_dpi = 72.0;
    let options = PdfOptions::default();
    let opaque = PdfOptions { transparency: false, ..Default::default() };
    let result = export_documents(&[(&cmyk, &options, None), (&rgb, &options, None), (&gray, &opaque, None)], true, &Interrupt::NONE).unwrap();
    let pdf = lopdf::Document::load_mem(&result.bytes).unwrap();
    let pages = pdf.get_pages();
    assert_eq!(pages.len(), 3);
    for ((_, id), (width, height, channels)) in pages.iter().zip([(12.0, 6.0, 4), (4.0, 2.0, 3), (4.0, 2.0, 1)]) {
        assert_eq!(pdf.get_page_content(*id).unwrap().starts_with(b"q 1 g"), channels == 1);
        let page = pdf.get_object(*id).unwrap().as_dict().unwrap();
        let bounds = page.get(b"MediaBox").unwrap().as_array().unwrap();
        assert!((bounds[2].as_float().or_else(|_| bounds[2].as_i64().map(|v| v as f32)).unwrap() - width).abs() < 0.001);
        assert!((bounds[3].as_float().or_else(|_| bounds[3].as_i64().map(|v| v as f32)).unwrap() - height).abs() < 0.001);
        let group = page.get(b"Group").unwrap().as_dict().unwrap();
        let cs = group.get(b"CS").unwrap().as_array().unwrap();
        let icc = pdf.get_object(cs[1].as_reference().unwrap()).unwrap().as_stream().unwrap();
        assert_eq!(icc.dict.get(b"N").unwrap().as_i64().unwrap(), channels);
        let profile = Profile::parse(&icc.decompressed_content().unwrap()).unwrap();
        assert_eq!(
            profile.color_space,
            match channels {
                1 => ColorSpace::Gray,
                4 => ColorSpace::Cmyk,
                _ => ColorSpace::Rgb,
            }
        );
    }
}

#[test]
fn combined_pdf_x_has_one_output_intent_and_rejects_conflicting_choices() {
    let rgb = document(ColorMode::Rgb, SampleType::U16);
    let gray = document(ColorMode::Grayscale, SampleType::F32);
    let options = PdfOptions { standard: PdfStandard::X4, output_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()), ..Default::default() };
    let result = export_documents(&[(&rgb, &options, None), (&gray, &options, None)], false, &Interrupt::NONE).unwrap();
    let pdf = lopdf::Document::load_mem(&result.bytes).unwrap();
    assert_eq!(pdf.catalog().unwrap().get(b"OutputIntents").unwrap().as_array().unwrap().len(), 1);
    for id in pdf.get_pages().values() {
        let page = pdf.get_object(*id).unwrap().as_dict().unwrap();
        assert_eq!(page.get(b"TrimBox").unwrap(), page.get(b"MediaBox").unwrap());
    }
    assert!(export_documents(&[(&rgb, &options, None), (&gray, &PdfOptions::default(), None)], false, &Interrupt::NONE).is_err());
    assert!(export_documents(&[], false, &Interrupt::NONE).is_err());
}

#[test]
fn a_documents_artboards_stay_together_in_a_combined_pdf() {
    let first = document(ColorMode::Rgb, SampleType::U8);
    let mut boards = document(ColorMode::Rgb, SampleType::F32);
    boards.layers.clear();
    for (name, width) in [("Cover", 4), ("Back", 8)] {
        let mut layer = Layer::group(name, vec![]);
        if let LayerContent::Group(group) = &mut layer.content {
            group.artboard = Some(Artboard::new(Rect::new(0, 0, width, 2)));
        }
        boards.layers.push(layer);
    }
    let options = PdfOptions::default();
    let result = export_documents(&[(&first, &options, None), (&boards, &options, None), (&first, &options, None)], true, &Interrupt::NONE).unwrap();
    let pdf = lopdf::Document::load_mem(&result.bytes).unwrap();
    assert_eq!(pdf.get_pages().len(), 4);
    assert!(pdf.catalog().unwrap().has(b"PageLabels"));
    let ctl = Interrupt::cancel_only(&|| true);
    assert!(matches!(export_documents(&[(&first, &options, None)], true, &ctl), Err(IoError::Cancelled)));
}

#[test]
fn trim_marks_and_raster_ppi_follow_the_physical_export_size() {
    let mut doc = document(ColorMode::Rgb, SampleType::U8);
    doc.size = Size::new(1774, 887);
    doc.resolution_dpi = 72.0;
    let original = doc.clone();
    let options = PdfOptions {
        trim_mm: Some([70.0, 35.0]),
        crop_marks: true,
        raster_ppi: Some(300.0),
        standard: PdfStandard::X4,
        output_profile: Some(Builtin::CoatedCmyk.profile().to_bytes()),
        ..Default::default()
    };
    let (pdf, result) = parsed(&doc, &options);
    let page_id = pdf.get_pages()[&1];
    let page = pdf.get_dictionary(page_id).unwrap();
    let box_values = |key| page.get(key).unwrap().as_array().unwrap().iter().map(|v| f64::from(v.as_float().unwrap())).collect::<Vec<_>>();
    let trim = box_values(b"TrimBox");
    let media = box_values(b"MediaBox");
    assert!((trim[2] - trim[0] - 70.0 * PT_PER_MM).abs() < 0.001);
    assert!((trim[3] - trim[1] - 35.0 * PT_PER_MM).abs() < 0.001);
    assert!(media[0] < trim[0] && media[1] < trim[1] && media[2] > trim[2] && media[3] > trim[3]);
    assert_eq!(box_values(b"BleedBox"), trim);
    let content = String::from_utf8(pdf.get_page_content(page_id).unwrap()).unwrap();
    assert!(content.contains("re W n") && content.contains("0.25 w") && content.ends_with("S Q\n"));
    let image = main_image(&pdf);
    assert_eq!(image.dict.get(b"Width").unwrap().as_i64().unwrap(), 827);
    assert_eq!(image.dict.get(b"Height").unwrap().as_i64().unwrap(), 414);
    assert!(image.dict.has(b"SMask"));
    let intent = pdf.catalog().unwrap().get(b"OutputIntents").unwrap().as_array().unwrap()[0].as_reference().unwrap();
    let profile = pdf.get_dictionary(intent).unwrap().get(b"DestOutputProfile").unwrap().as_reference().unwrap();
    let embedded_profile = pdf.get_object(profile).unwrap().as_stream().unwrap().decompressed_content().unwrap();
    assert_eq!(embedded_profile.as_slice(), options.output_profile.unwrap().as_slice());
    assert!(!result.warnings.iter().any(|w| w.contains("below 300 PPI")));
    assert_eq!(doc, original);
}

#[test]
fn placed_svg_keeps_gradients_opacity_transformed_strokes_and_warns_on_effects() {
    use photocraft_doc::{SmartObject, SmartSource};
    use photocraft_geom::Affine;
    let mut doc = Document::new("Placed SVG", Size::new(120, 80), ColorMode::Rgb, SampleType::U8);
    let make = |name: &str, body: &str| {
        let bytes = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="60" height="50">{body}</svg>"#).into_bytes();
        let smart = SmartObject::new(SmartSource::Embedded { file_name: format!("{name}.svg"), bytes: Arc::new(bytes) }, Affine::translate(10.0, 5.0), None);
        Layer::new(name, LayerContent::Smart(smart))
    };
    doc.layers.push(make(
        "SVG",
        r##"
        <defs>
          <linearGradient id="l"><stop stop-color="#f00"/><stop offset=".3" stop-color="#0f0"/><stop offset="1" stop-color="#00f"/></linearGradient>
          <radialGradient id="r" cx=".35" cy=".4"><stop stop-color="#fff"/><stop offset="1" stop-color="#000"/></radialGradient>
        </defs>
        <g transform="translate(6 3) rotate(12)" opacity=".8">
          <rect x="3" y="2" width="32" height="20" fill="url(#l)" stroke="url(#r)" stroke-width="2" stroke-dasharray="3 2"/>
          <circle cx="25" cy="24" r="8" fill="url(#r)"/>
        </g>"##,
    ));
    let (pdf, result) = parsed(&doc, &PdfOptions::default());
    let LayerContent::Smart(smart) = &doc.layers[0].content else { panic!("SVG fixture") };
    let SmartSource::Embedded { bytes, .. } = &smart.source else { panic!("embedded fixture") };
    let reference = crate::svg::rasterize_bounded(bytes, 1.0, 10_000).unwrap();
    let rendered = crate::import_with_options("placed.pdf", &result.bytes, &crate::ImportOptions { pdf_dpi: 72.0, ..Default::default() }).unwrap().document;
    let LayerContent::Raster(raster) = &rendered.layers[0].children().unwrap()[0].content else { panic!("PDF output raster") };
    let mut error = 0.0;
    let mut matching_area = 0;
    for y in 1..49 {
        for x in 1..59 {
            let rgba = reference.get(x, y);
            let inside = [(x, y), (x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)].into_iter().all(|(x, y)| reference.get(x, y)[3] > 0.78);
            if inside {
                let actual = raster.rgba(x + 10, y + 5);
                error += rgba.into_iter().zip(actual).map(|(a, b)| (a - b).abs()).sum::<f32>();
                matching_area += 1;
            }
        }
    }
    assert!(matching_area > 300 && error / (matching_area as f32 * 4.0) < 0.035, "matched {matching_area} pixels, total error {error}");
    let page = String::from_utf8(pdf.get_page_content(pdf.get_pages()[&1]).unwrap()).unwrap();
    assert!(page.contains("/Vector0 Do") && !page.contains("/Raster0 Do"));
    let forms: Vec<_> = pdf
        .objects
        .values()
        .filter_map(|obj| obj.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|name| name == b"Form"))
        .collect();
    assert!(forms.iter().any(|s| s.dict.has(b"Group")));
    let paths = forms.iter().filter_map(|s| s.decompressed_content().ok()).map(|b| String::from_utf8(b).unwrap()).collect::<String>();
    assert!(paths.contains(" cm") && paths.contains(" scn") && paths.contains(" SCN") && paths.contains("2 w"));
    let mut shading_types: Vec<_> = pdf
        .objects
        .values()
        .filter_map(|obj| obj.as_dict().ok())
        .filter_map(|d| d.get(b"Shading").and_then(lopdf::Object::as_dict).ok())
        .filter_map(|d| d.get(b"ShadingType").and_then(lopdf::Object::as_i64).ok())
        .collect();
    shading_types.sort_unstable();
    assert_eq!(shading_types, [2, 3, 3]);
    assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector/text")));
    doc.layers.push(make(
        "Blurred SVG",
        r##"<defs><filter id="f"><feGaussianBlur stdDeviation="1"/></filter></defs>
        <rect x="5" y="5" width="20" height="10" filter="url(#f)" fill="#f00"/>"##,
    ));
    let (_, result) = parsed(&doc, &PdfOptions::default());
    assert!(result.warnings.iter().any(|w| w.contains("rasterized vector/text") && w.contains("Blurred SVG")));
}

#[test]
fn shape_gradient_aligned_stroke_and_opacity_keep_pdf_geometry() {
    use photocraft_doc::{GradientStyle, PathOp, ShapeStroke, StrokeAlign};
    let mut doc = document(ColorMode::Rgb, SampleType::U8);
    let mut layer = shape();
    layer.opacity = 0.6;
    let LayerContent::Shape(s) = &mut layer.content else { panic!("shape fixture") };
    s.fill = Some(Fill::gradient(
        vec![(0.0, photocraft_color::Color::rgb(0.0, 1.0, 0.0)), (1.0, photocraft_color::Color::rgb(0.0, 0.0, 1.0))],
        0.0,
        1.0,
        GradientStyle::Linear,
        false,
    ));
    s.path.subpaths.push(Subpath::polygon(&[(2.0, 0.1), (2.7, 0.1), (2.7, 0.3)]).with_op(PathOp::Subtract));
    s.stroke = Some(ShapeStroke { width: 0.5, align: StrokeAlign::Inside, dashes: vec![2.0, 1.0], ..Default::default() });
    doc.layers.push(layer);
    let (pdf, result) = parsed(&doc, &PdfOptions::default());
    let page = String::from_utf8(pdf.get_page_content(pdf.get_pages()[&1]).unwrap()).unwrap();
    assert!(page.contains("/Vector0 Do"));
    let paths = pdf
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .filter(|s| s.dict.get(b"Subtype").and_then(lopdf::Object::as_name).is_ok_and(|n| n == b"Form"))
        .filter_map(|s| s.decompressed_content().ok())
        .map(|b| String::from_utf8(b).unwrap())
        .collect::<String>();
    assert!(paths.contains(" scn") && paths.contains("W* n") && paths.contains("1 w") && paths.contains("[1 0.5 ] 0 d"));
    assert!(!result.warnings.iter().any(|w| w.contains("rasterized vector/text")));
}
