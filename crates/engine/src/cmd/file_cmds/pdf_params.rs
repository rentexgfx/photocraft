//! One PDF parameter contract for engine saves, the desktop prompt and action playback.

use photocraft_color::ColorMode;
use photocraft_io::pdf::{PdfOptions, PdfStandard};
use serde_json::Value;

use crate::{EngineError, Result, Session};

const KEYS: [&str; 9] = [
    "pdfStandard",
    "pdfColorMode",
    "pdfDestinationProfile",
    "pdfOutputProfile",
    "pdfTransparency",
    "pdfIncludeVectors",
    "pdfRasterPpi",
    "pdfTrimMm",
    "pdfCropMarks",
];

#[derive(Clone, Debug, PartialEq)]
pub struct PdfParams {
    pub standard: PdfStandard,
    pub mode: Option<ColorMode>,
    pub destination: String,
    pub output: String,
    pub transparency: bool,
    pub vectors: bool,
    pub ppi: Option<f32>,
    pub trim_mm: Option<[f64; 2]>,
    pub crop_marks: bool,
}

impl Default for PdfParams {
    fn default() -> Self {
        Self {
            standard: PdfStandard::None,
            mode: None,
            destination: String::new(),
            output: "working-cmyk".into(),
            transparency: true,
            vectors: true,
            ppi: None,
            trim_mm: None,
            crop_marks: false,
        }
    }
}

impl PdfParams {
    /// Absent means legacy automation behavior; explicit `none` is an answered PDF choice.
    pub fn parse(params: &Value, cmd: &str) -> Result<Option<Self>> {
        if !KEYS.iter().any(|key| params.get(key).is_some()) {
            return Ok(None);
        }
        let bad = |message: String| EngineError::BadParams { cmd: cmd.into(), msg: message };
        let string = |key: &str| -> Result<Option<&str>> {
            match params.get(key) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) if s.len() <= 4096 => Ok(Some(s)),
                _ => Err(bad(format!("`{key}` must be a string of at most 4096 bytes"))),
            }
        };
        let standard = match string("pdfStandard")?.unwrap_or("none") {
            "none" => PdfStandard::None,
            "x4" | "x4-2008" => PdfStandard::X4,
            _ => return Err(bad("`pdfStandard` must be none or x4-2008".into())),
        };
        let mode = match string("pdfColorMode")?.unwrap_or("document") {
            "document" => None,
            "rgb" => Some(ColorMode::Rgb),
            "cmyk" => Some(ColorMode::Cmyk),
            "gray" | "grayscale" => Some(ColorMode::Grayscale),
            _ => return Err(bad("`pdfColorMode` must be document, rgb, cmyk or gray".into())),
        };
        let ppi = match params.get("pdfRasterPpi") {
            None | Some(Value::Null) => None,
            Some(v) => Some(
                v.as_f64()
                    .filter(|v| v.is_finite() && (1.0..=30_000.0).contains(v))
                    .ok_or_else(|| bad("`pdfRasterPpi` must be 1..30000, or null to retain resolution".into()))? as f32,
            ),
        };
        let invalid_trim = || bad("pdfTrimMm must be [width, height] in millimeters (0.1 to 5080), or null".into());
        let trim_mm = match params.get("pdfTrimMm") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let Some([width, height]) = value.as_array().map(Vec::as_slice) else { return Err(invalid_trim()) };
                let dimension = |v: &Value| v.as_f64().filter(|mm| (0.1..=5080.0).contains(mm)).ok_or_else(invalid_trim);
                Some([dimension(width)?, dimension(height)?])
            }
        };
        Ok(Some(Self {
            trim_mm,
            crop_marks: super::save::tiff_bool_param(params, "pdfCropMarks", cmd)?.unwrap_or(false),
            standard,
            mode,
            ppi,
            destination: string("pdfDestinationProfile")?.unwrap_or("").into(),
            output: string("pdfOutputProfile")?.unwrap_or("working-cmyk").into(),
            transparency: super::save::tiff_bool_param(params, "pdfTransparency", cmd)?.unwrap_or(true),
            vectors: super::save::tiff_bool_param(params, "pdfIncludeVectors", cmd)?.unwrap_or(true),
        }))
    }

    /// Resolve with the session's color settings, before a background worker starts.
    pub fn resolve(&self, session: &Session) -> Result<PdfOptions> {
        let doc = &session.active().ok_or(EngineError::NoDocument)?.doc;
        self.resolve_document(doc, &session.color.settings)
    }

    pub fn validate_automation(&self) -> Result<()> {
        if [&self.destination, &self.output]
            .iter()
            .any(|spec| spec.contains('/') || spec.contains('\\') || spec.to_ascii_lowercase().ends_with(".icc") || spec.to_ascii_lowercase().ends_with(".icm"))
        {
            return Err(EngineError::Other(
                "PDF automation accepts built-in, working and document profiles; profile files require interactive selection".into(),
            ));
        }
        Ok(())
    }

    /// Batch saves resolve against each output document, rather than the batch's initial tab.
    pub fn resolve_document(&self, doc: &photocraft_doc::Document, settings: &crate::color_cmds::ColorSettings) -> Result<PdfOptions> {
        if crate::jobs::authorization_installed() {
            self.validate_automation()?;
        }
        if doc.mode == ColorMode::Multichannel && self.standard == PdfStandard::None && self.mode.is_none() && self.destination.is_empty() {
            return Ok(PdfOptions {
                transparency: self.transparency,
                vectors: self.vectors,
                raster_ppi: self.ppi,
                trim_mm: self.trim_mm,
                crop_marks: self.crop_marks,
                ..Default::default()
            });
        }
        let mode = self.mode.unwrap_or(doc.mode);
        let resolve = |spec: &str, mode| {
            let working = |mode| match mode {
                ColorMode::Cmyk => settings.working_cmyk.as_str(),
                ColorMode::Grayscale => settings.working_gray.as_str(),
                _ => settings.working_rgb.as_str(),
            };
            let spec = match spec {
                "working" | "default" => working(mode),
                "working-cmyk" | "workingCmyk" => working(ColorMode::Cmyk),
                "working-rgb" | "workingRgb" => working(ColorMode::Rgb),
                "working-gray" | "workingGray" => working(ColorMode::Grayscale),
                "document" if doc.icc_profile.is_none() => working(doc.mode),
                other => other,
            };
            crate::color_cmds::resolve_profile(spec, Some(doc), Some(mode))
        };
        let source = match &doc.icc_profile {
            Some(profile) => profile.clone(),
            None => resolve("working", doc.mode)?.to_bytes(),
        };
        let destination = if self.destination.is_empty() {
            if mode == doc.mode { source.clone() } else { resolve("working", mode)?.to_bytes() }
        } else {
            resolve(&self.destination, mode)?.to_bytes()
        };
        let output = if self.standard == PdfStandard::X4 { Some(resolve(&self.output, ColorMode::Cmyk)?.to_bytes()) } else { None };
        let options = PdfOptions {
            standard: self.standard,
            color_mode: self.mode,
            source_profile: Some(source),
            destination_profile: Some(destination),
            output_profile: output,
            transparency: self.transparency,
            vectors: self.vectors,
            raster_ppi: self.ppi,
            trim_mm: self.trim_mm,
            crop_marks: self.crop_marks,
            intent: settings.intent(),
            black_point_compensation: settings.bpc,
        };
        if doc.mode != ColorMode::Multichannel {
            photocraft_io::pdf::validate_print(doc, &options).map_err(|e| EngineError::Other(e.to_string()))?;
        }
        Ok(options)
    }

    /// Replace the whole recorded choice, including a formerly enabled downsample setting.
    pub fn record(&self, params: &mut Value) {
        if !params.is_object() {
            *params = Value::Object(Default::default());
        }
        params["pdfStandard"] = (if self.standard == PdfStandard::X4 { "x4-2008" } else { "none" }).into();
        params["pdfColorMode"] = match self.mode {
            Some(ColorMode::Rgb) => "rgb",
            Some(ColorMode::Cmyk) => "cmyk",
            Some(ColorMode::Grayscale) => "gray",
            _ => "document",
        }
        .into();
        params["pdfDestinationProfile"] = self.destination.clone().into();
        params["pdfOutputProfile"] = self.output.clone().into();
        params["pdfTransparency"] = self.transparency.into();
        params["pdfIncludeVectors"] = self.vectors.into();
        params["pdfRasterPpi"] = self.ppi.map_or(Value::Null, Value::from);
        params["pdfTrimMm"] = self.trim_mm.map_or(Value::Null, |size| serde_json::json!(size));
        params["pdfCropMarks"] = self.crop_marks.into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bad_pdf_parameters_are_rejected_and_choices_round_trip() {
        for params in [
            json!({"pdfTransparency":1}),
            json!({"pdfIncludeVectors":"yes"}),
            json!({"pdfStandard":"x1a"}),
            json!({"pdfColorMode":"lab"}),
            json!({"pdfRasterPpi":0}),
            json!({"pdfTrimMm":[70]}),
            json!({"pdfTrimMm":[70,0]}),
            json!({"pdfCropMarks":"yes"}),
            json!({"pdfRasterPpi":1e100}),
            json!({"pdfOutputProfile":false}),
        ] {
            assert!(PdfParams::parse(&params, "file.saveACopy").is_err(), "{params}");
        }
        assert_eq!(PdfParams::parse(&json!({}), "save").unwrap(), None);
        let choice = PdfParams { standard: PdfStandard::X4, ppi: Some(300.0), trim_mm: Some([70.0, 35.0]), crop_marks: true, ..Default::default() };
        let mut recorded = json!({});
        choice.record(&mut recorded);
        assert_eq!(PdfParams::parse(&recorded, "save").unwrap(), Some(choice));
        PdfParams::default().record(&mut recorded);
        assert!(recorded["pdfRasterPpi"].is_null());
    }

    #[test]
    fn save_options_resolve_each_batch_document_and_preserve_its_identity() {
        use photocraft_color::SampleType;
        use photocraft_doc::{Document, Size};
        let mut session = Session::new();
        let source = Document::new("RGB master", Size { width: 2, height: 2 }, ColorMode::Rgb, SampleType::F32);
        session.add_document(source, Some("master.psd".into()));
        let save = super::super::save::SaveOpts::from_params(&session, &json!({"pdfStandard":"x4","pdfColorMode":"document"}), "file.saveACopy").unwrap();
        let gray = Document::new("Gray output", Size { width: 2, height: 2 }, ColorMode::Grayscale, SampleType::U16);
        let (bytes, _) = super::super::save::encode(&gray, "print.pdf", save).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.6"));
        assert!(bytes.windows(b"GTS_PDFX".len()).any(|s| s == b"GTS_PDFX"));
        assert_eq!(gray.mode, ColorMode::Grayscale);
        assert!(gray.icc_profile.is_none());
        assert_eq!(session.active().unwrap().path.as_deref(), Some("master.psd"));
    }

    #[test]
    fn pdf_profile_files_are_not_resolved_for_other_export_formats() {
        let mut session = Session::new();
        session.execute("file.new", json!({"width":2,"height":2})).unwrap();
        let params = json!({"pdfStandard":"x4","pdfOutputProfile":"missing.icc"});
        let save = super::super::save::SaveOpts::from_params(&session, &params, "file.saveACopy").unwrap();
        let doc = &session.active().unwrap().doc;
        assert!(super::super::save::encode(doc, "image.png", save.clone()).is_ok());
        assert!(super::super::save::encode(doc, "print.pdf", save).is_err());
        assert!(PdfParams::parse(&params, "save").unwrap().unwrap().validate_automation().is_err());
    }

    #[test]
    fn tagged_documents_do_not_need_an_unrelated_working_profile() {
        let mut session = Session::new();
        session.execute("file.new", json!({"width":2,"height":2})).unwrap();
        let bytes = craft_cms::Builtin::Srgb.profile().to_bytes();
        std::sync::Arc::make_mut(&mut session.active_mut().unwrap().doc).icc_profile = Some(bytes.clone());
        session.color.settings.working_rgb = "missing.icc".into();
        let options = PdfParams::default().resolve(&session).unwrap();
        assert_eq!(options.source_profile, Some(bytes.clone()));
        assert_eq!(options.destination_profile, Some(bytes));
    }
}
