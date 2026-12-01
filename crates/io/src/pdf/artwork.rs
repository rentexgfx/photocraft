//! Vector artwork that needs PDF shading or transparency resources.

use std::{fmt::Write as _, sync::Arc};

use craft_pdf::{
    cos::{Dict, Document as PdfDocument, ObjRef, Object, Stream},
    write_raster::{ContentFillRule, ContentOp, ContentPath, ContentStroke, DeviceColor, VectorContent, encode_vector_content},
};
use craft_svg::tree::{draw::tiny_skia, usvg};
use photocraft_doc::{Document, SmartObject, SmartSource};
use photocraft_geom::Affine;

pub(super) fn numbers(values: impl IntoIterator<Item = f64>) -> Object {
    Object::Array(values.into_iter().map(Object::from).collect())
}

fn dict(entries: &[(&str, Object)]) -> Dict {
    let mut result = Dict::new();
    for (key, value) in entries {
        result.set(key.as_bytes().to_vec(), value.clone());
    }
    result
}

fn transform(t: tiny_skia::Transform) -> Affine {
    Affine { m: [t.sx, t.ky, t.kx, t.sy, t.tx, t.ty].map(f64::from) }
}

pub(super) fn matrix(t: Affine) -> Option<String> {
    encode_vector_content(&VectorContent { operations: vec![ContentOp::Concat(t.m)] })
}

pub(super) struct Gradient {
    pub coords: Vec<f64>,
    pub matrix: Affine,
    pub stops: Vec<(f64, Vec<f64>)>,
}

impl Gradient {
    fn pattern(&self, space: &Object) -> Dict {
        let domain = numbers([0.0, 1.0]);
        let segments: Vec<_> = self
            .stops
            .windows(2)
            .map(|pair| {
                Object::from(dict(&[
                    ("FunctionType", 2.into()),
                    ("Domain", domain.clone()),
                    ("N", 1.into()),
                    ("C0", numbers(pair[0].1.iter().copied())),
                    ("C1", numbers(pair[1].1.iter().copied())),
                ]))
            })
            .collect();
        let bounds = self.stops.iter().skip(1).take(self.stops.len().saturating_sub(2)).map(|stop| stop.0);
        let function = dict(&[
            ("FunctionType", 3.into()),
            ("Domain", domain),
            ("Bounds", numbers(bounds)),
            ("Encode", numbers((0..segments.len()).flat_map(|_| [0.0, 1.0]))),
            ("Functions", Object::Array(segments)),
        ]);
        let shading = dict(&[
            ("ShadingType", (if self.coords.len() == 4 { 2 } else { 3 }).into()),
            ("ColorSpace", space.clone()),
            ("Coords", numbers(self.coords.iter().copied())),
            ("Function", function.into()),
            ("Extend", Object::Array(vec![true.into(), true.into()])),
        ]);
        dict(&[("Type", Object::name("Pattern")), ("PatternType", 2.into()), ("Matrix", numbers(self.matrix.m)), ("Shading", shading.into())])
    }
}

#[derive(Default)]
pub(super) struct Artwork {
    pub content: String,
    gradients: Vec<Gradient>,
    alphas: Vec<f64>,
    forms: Vec<Artwork>,
    isolated: bool,
}

impl Artwork {
    pub fn alpha(&mut self, alpha: f64) {
        if alpha != 1.0 {
            let index = self.alphas.iter().position(|v| *v == alpha).unwrap_or_else(|| {
                self.alphas.push(alpha);
                self.alphas.len() - 1
            });
            let _ = writeln!(self.content, "/A{index} gs");
        }
    }

    pub fn gradient(&mut self, g: Gradient, stroke: bool) {
        let index = self.gradients.len();
        self.gradients.push(g);
        self.content.push_str(if stroke { "/Pattern CS " } else { "/Pattern cs " });
        let _ = writeln!(self.content, "/P{index} {}", if stroke { "SCN" } else { "scn" });
    }

    pub fn group(&mut self, mut art: Artwork, alpha: f64) {
        art.isolated = true;
        self.content.push_str("q\n");
        self.alpha(alpha);
        let _ = writeln!(self.content, "/G{} Do\nQ", self.forms.len());
        self.forms.push(art);
    }

    pub fn memory_estimate(&self) -> u64 {
        // Form dictionaries and the temporary encoded/decoded content coexist during finalization.
        self.gradients
            .iter()
            .fold((self.content.len() as u64).saturating_mul(4), |bytes, gradient| bytes.saturating_add((gradient.stops.len() as u64).saturating_mul(512)))
            .saturating_add((self.alphas.len() as u64).saturating_mul(256))
            .saturating_add(1024)
            .saturating_add(self.forms.iter().fold(0u64, |total, form| total.saturating_add(form.memory_estimate())))
    }

    pub fn hash(&self, hash: &mut blake3::Hasher) {
        hash.update(self.content.as_bytes());
        for v in &self.alphas {
            hash.update(&v.to_le_bytes());
        }
        for g in &self.gradients {
            for v in g.coords.iter().chain(&g.matrix.m) {
                hash.update(&v.to_le_bytes());
            }
            for (position, components) in &g.stops {
                hash.update(&position.to_le_bytes());
                for v in components {
                    hash.update(&v.to_le_bytes());
                }
            }
        }
        for child in &self.forms {
            child.hash(hash);
        }
    }

    pub fn write(&self, pdf: &mut PdfDocument, bounds: [f64; 4], space: &Object, default_space: &str) -> ObjRef {
        let mut resources = dict(&[("ColorSpace", dict(&[(default_space, space.clone())]).into())]);
        let mut patterns = Dict::new();
        for (i, gradient) in self.gradients.iter().enumerate() {
            patterns.set(format!("P{i}").into_bytes(), pdf.add(gradient.pattern(space)));
        }
        let mut states = Dict::new();
        for (i, &alpha) in self.alphas.iter().enumerate() {
            states.set(format!("A{i}").into_bytes(), dict(&[("ca", alpha.into()), ("CA", alpha.into())]));
        }
        let mut forms = Dict::new();
        for (i, form) in self.forms.iter().enumerate() {
            forms.set(format!("G{i}").into_bytes(), form.write(pdf, bounds, space, default_space));
        }
        resources.set(b"Pattern".to_vec(), patterns);
        resources.set(b"ExtGState".to_vec(), states);
        resources.set(b"XObject".to_vec(), forms);
        let mut form =
            dict(&[("Type", Object::name("XObject")), ("Subtype", Object::name("Form")), ("BBox", numbers(bounds)), ("Resources", resources.into())]);
        if self.isolated {
            form.set(b"Group".to_vec(), dict(&[("S", Object::name("Transparency")), ("CS", space.clone()), ("I", true.into())]));
        }
        pdf.add(Stream::flate(form, self.content.as_bytes()))
    }
}

pub(super) fn svg_source(doc: &Document, smart: &SmartObject) -> Option<Arc<Vec<u8>>> {
    match &smart.source {
        SmartSource::Embedded { bytes, .. } => crate::svg::is_svg(bytes).then(|| bytes.clone()),
        SmartSource::Linked { path } => {
            crate::linked::find_linked_file(&doc.metadata, path).filter(|file| crate::svg::is_svg(&file.bytes)).map(|file| Arc::new(file.bytes))
        }
    }
}

pub(super) fn is_svg_layer(doc: &Document, smart: &SmartObject) -> bool {
    let name = match &smart.source {
        SmartSource::Embedded { file_name, .. } => file_name.clone(),
        SmartSource::Linked { path } => crate::linked::embedded_file_name(&doc.metadata, path).unwrap_or_else(|| path.clone()),
    };
    name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("svgz"))
        || matches!(&smart.source, SmartSource::Embedded { bytes, .. } if crate::svg::is_svg(bytes))
}

pub(super) fn svg(smart: &SmartObject, bytes: &[u8], allow_alpha: bool) -> Option<(Artwork, [f64; 4], Affine)> {
    if smart.warp.is_some()
        || smart.perspective.is_some()
        || smart.stack_mode.is_some()
        || smart.vector_preview.is_some()
        || (smart.filters_enabled && smart.smart_filters.iter().any(|f| f.visible))
    {
        return None;
    }
    matrix(smart.transform)?;
    let [a, b, c, d, _, _] = smart.transform.m;
    let determinant = a * d - b * c;
    if determinant == 0.0 || !determinant.is_finite() {
        return None;
    }
    let tree = crate::svg::pdf_tree(bytes).ok()?;
    let size = tree.size();
    let bounds = [0.0, 0.0, f64::from(size.width()), f64::from(size.height())];
    let mut art = Artwork::default();
    let mut budget = 100_000;
    svg_group(&mut art, tree.root(), allow_alpha, 0, &mut budget)?;
    Some((art, bounds, smart.transform))
}

fn svg_group(art: &mut Artwork, group: &usvg::Group, allow_alpha: bool, depth: usize, budget: &mut usize) -> Option<()> {
    if depth > 64 || group.clip_path().is_some() || group.mask().is_some() || !group.filters().is_empty() || group.blend_mode() != usvg::BlendMode::Normal {
        return None;
    }
    let alpha = f64::from(group.opacity().get());
    if alpha == 0.0 {
        return Some(());
    }
    let isolated = group.isolate() || alpha != 1.0;
    if isolated && !allow_alpha {
        return None;
    }
    let mut form = Artwork::default();
    let target = if isolated { &mut form } else { &mut *art };
    for child in group.children() {
        *budget = budget.checked_sub(1)?;
        match child {
            usvg::Node::Group(g) => svg_group(target, g, allow_alpha, depth + 1, budget)?,
            usvg::Node::Path(p) if p.is_visible() => svg_path(target, p, allow_alpha, budget)?,
            usvg::Node::Path(_) => {}
            usvg::Node::Text(t) => svg_group(target, t.flattened(), allow_alpha, depth + 1, budget)?,
            usvg::Node::Image(_) => return None,
        }
    }
    if isolated {
        art.group(form, alpha);
    }
    Some(())
}

fn svg_color(c: usvg::Color) -> [f64; 3] {
    [c.red, c.green, c.blue].map(|v| f64::from(v) / 255.0)
}

fn svg_paint(art: &mut Artwork, paint: &usvg::Paint, t: Affine, stroke: bool, budget: &mut usize) -> Option<(DeviceColor, f64)> {
    let (base, coords): (&usvg::BaseGradient, _) = match paint {
        usvg::Paint::Color(c) => return Some((DeviceColor::Rgb(svg_color(*c)), 1.0)),
        usvg::Paint::LinearGradient(g) => (g, vec![g.x1(), g.y1(), g.x2(), g.y2()]),
        usvg::Paint::RadialGradient(g) => (g, vec![g.fx(), g.fy(), g.fr().get(), g.cx(), g.cy(), g.r().get()]),
        usvg::Paint::Pattern(_) => return None,
    };
    *budget = budget.checked_sub(base.stops().len())?;
    let alpha = base.stops().first()?.opacity().get();
    if base.stops().len() > 4096 || base.stops().len() < 2 {
        return None;
    }
    if base.spread_method() != usvg::SpreadMethod::Pad
        || base.stops().iter().any(|s| s.opacity().get() != alpha)
        || base.stops().windows(2).any(|s| s[0].offset().get() >= s[1].offset().get())
    {
        return None;
    }
    let mut stops: Vec<_> = base.stops().iter().map(|s| (f64::from(s.offset().get()), svg_color(s.color()).to_vec())).collect();
    let first = stops.first()?.clone();
    if first.0 > 0.0 {
        stops.insert(0, (0.0, first.1));
    }
    let last = stops.last()?.clone();
    if last.0 < 1.0 {
        stops.push((1.0, last.1));
    }
    let matrix = t.mul(&transform(base.transform()));
    if !matrix.m.into_iter().all(f64::is_finite) {
        return None;
    }
    art.gradient(Gradient { coords: coords.into_iter().map(f64::from).collect(), matrix, stops }, stroke);
    Some((DeviceColor::Rgb([0.0; 3]), f64::from(alpha)))
}

/// Serialize geometry and the paint operator using the shared writer. When the paint is a
/// pattern, the caller has already selected it and the placeholder device color is skipped.
pub(super) fn encode_path(path: ContentPath, pattern: bool) -> Option<String> {
    let encoded = encode_vector_content(&VectorContent { operations: vec![ContentOp::Path(path)] })?;
    if pattern { Some(encoded.split_once('\n')?.1.to_owned()) } else { Some(encoded) }
}

fn svg_path(art: &mut Artwork, path: &usvg::Path, allow_alpha: bool, budget: &mut usize) -> Option<()> {
    *budget = budget.checked_sub(path.data().points().len())?;
    let t = transform(path.abs_transform());
    let ctm = matrix(t)?;
    let elements = super::shapes::path_elements(&crate::svg::knots(path.data()), false)?;
    let order = match path.paint_order() {
        usvg::PaintOrder::FillAndStroke => [false, true],
        usvg::PaintOrder::StrokeAndFill => [true, false],
    };
    for stroke in order {
        let (paint, opacity) = if stroke {
            let Some(s) = path.stroke() else { continue };
            (s.paint(), s.opacity().get())
        } else {
            let Some(f) = path.fill() else { continue };
            (f.paint(), f.opacity().get())
        };
        art.content.push_str("q\n");
        art.content.push_str(&ctm);
        let (color, alpha) = svg_paint(art, paint, t, stroke, budget)?;
        let alpha = alpha * f64::from(opacity);
        if alpha != 1.0 && !allow_alpha {
            return None;
        }
        art.alpha(alpha);
        let mut pdf_path = ContentPath { elements: elements.clone(), ..Default::default() };
        if let Some(s) = path.stroke().filter(|_| stroke) {
            pdf_path.stroke = Some(ContentStroke {
                color,
                width: f64::from(s.width().get()),
                miter_limit: f64::from(s.miterlimit().get()),
                cap: match s.linecap() {
                    usvg::LineCap::Butt => 0,
                    usvg::LineCap::Round => 1,
                    usvg::LineCap::Square => 2,
                },
                join: match s.linejoin() {
                    usvg::LineJoin::Miter => 0,
                    usvg::LineJoin::Round => 1,
                    usvg::LineJoin::Bevel => 2,
                    usvg::LineJoin::MiterClip => return None,
                },
                dashes: s.dasharray().unwrap_or(&[]).iter().copied().map(f64::from).collect(),
                dash_offset: f64::from(s.dashoffset()),
            });
        } else if let Some(f) = path.fill() {
            pdf_path.fill = Some((
                color,
                match f.rule() {
                    usvg::FillRule::NonZero => ContentFillRule::NonZero,
                    usvg::FillRule::EvenOdd => ContentFillRule::EvenOdd,
                },
            ));
        }
        art.content.push_str(&encode_path(pdf_path, !matches!(paint, usvg::Paint::Color(_)))?);
        art.content.push_str("Q\n");
    }
    Some(())
}

pub(super) fn scale_path(path: &mut ContentPath, t: Affine, scale: f64) {
    use craft_pdf::write_raster::PathElement;
    let map = |p: &mut [f64; 2]| {
        let q = t.apply(photocraft_geom::Point::new(p[0], p[1]));
        *p = [q.x, q.y];
    };
    for element in &mut path.elements {
        match element {
            PathElement::MoveTo(p) | PathElement::LineTo(p) => map(p),
            PathElement::CubicTo(a, b, c) => {
                map(a);
                map(b);
                map(c);
            }
            PathElement::Close => {}
        }
    }
    if let Some(stroke) = &mut path.stroke {
        stroke.width *= scale;
        stroke.dash_offset *= scale;
        stroke.dashes.iter_mut().for_each(|dash| *dash *= scale);
    }
}

pub(super) fn shape(
    shape: &photocraft_doc::ShapeLayer,
    mode: photocraft_color::ColorMode,
    canvas: photocraft_geom::Rect,
    rect: photocraft_geom::Rect,
    opacity: f32,
    allow_alpha: bool,
) -> Option<super::VectorForm> {
    use photocraft_doc::StrokeAlign;
    if shape.has_soft_mask() || shape.path.inverted || !(0.0..=1.0).contains(&opacity) || (!allow_alpha && opacity != 1.0) {
        return None;
    }
    let coords = |r: photocraft_geom::Rect| (f64::from(r.x0), f64::from(r.y0), f64::from(r.x1), f64::from(r.y1));
    let frame = shape.path.control_bounds()?;
    let canvas = coords(canvas);
    let bounds = [f64::from(rect.x0), f64::from(rect.y0), f64::from(rect.x1), f64::from(rect.y1)];
    let mut art = Artwork::default();
    if let Some(fill) = &shape.fill {
        art.content.push_str("q\n");
        let (elements, rule) = super::shapes::fill_elements(&shape.path)?;
        let (color, alpha, patterned) = shape_paint(&mut art, fill, mode, frame, canvas, false)?;
        if alpha != 1.0 && !allow_alpha {
            return None;
        }
        art.alpha(alpha);
        art.content.push_str(&encode_path(ContentPath { elements, fill: Some((color, rule)), stroke: None }, patterned)?);
        art.content.push_str("Q\n");
    }
    if let Some(s) = &shape.stroke {
        use photocraft_doc::{LineCap, LineJoin};
        s.validate().ok()?;
        if s.width > 0.0 && s.opacity > 0.0 {
            art.content.push_str("q\n");
            let base_width = f64::from(s.width);
            let mut width = base_width;
            if s.align != StrokeAlign::Center && shape.path.subpaths.iter().all(|sp| sp.closed) {
                let (elements, rule) = super::shapes::fill_elements(&shape.path)?;
                let clip = encode_path(ContentPath { elements, fill: Some((DeviceColor::Gray(0.0), rule)), stroke: None }, true)?;
                let geometry = clip.strip_suffix(if rule == ContentFillRule::EvenOdd { "f*\n" } else { "f\n" })?;
                let outside = s.align == StrokeAlign::Outside;
                if outside {
                    if rule != ContentFillRule::EvenOdd && shape.path.subpaths.len() != 1 {
                        return None;
                    }
                    let (x, y, w, h) = (bounds[0], bounds[1], bounds[2] - bounds[0], bounds[3] - bounds[1]);
                    let _ = writeln!(art.content, "{x} {y} {w} {h} re");
                }
                art.content.push_str(geometry);
                art.content.push_str(if outside || rule == ContentFillRule::EvenOdd { "W* n\n" } else { "W n\n" });
                width *= 2.0;
            }
            let (color, alpha, patterned) = shape_paint(&mut art, &s.paint, mode, frame, canvas, true)?;
            let alpha = alpha * f64::from(s.opacity);
            if alpha != 1.0 && !allow_alpha {
                return None;
            }
            art.alpha(alpha);
            let stroke = ContentStroke {
                color,
                width,
                miter_limit: f64::from(s.miter_limit),
                cap: match s.cap {
                    LineCap::Butt => 0,
                    LineCap::Round => 1,
                    LineCap::Square => 2,
                },
                join: match s.join {
                    LineJoin::Miter => 0,
                    LineJoin::Round => 1,
                    LineJoin::Bevel => 2,
                },
                dashes: s.dashes.iter().map(|d| f64::from(*d) * base_width).collect(),
                dash_offset: f64::from(s.dash_offset) * base_width,
            };
            let elements = super::shapes::path_elements(&shape.path.subpaths, false)?;
            art.content.push_str(&encode_path(ContentPath { elements, fill: None, stroke: Some(stroke) }, patterned)?);
            art.content.push_str("Q\n");
        }
    }
    if opacity != 1.0 {
        let mut group = Artwork::default();
        group.group(art, f64::from(opacity));
        art = group;
    }
    Some(super::VectorForm { art, bounds, transform: Affine::IDENTITY })
}

type Frame = (f64, f64, f64, f64);

fn shape_paint(
    art: &mut Artwork,
    fill: &photocraft_doc::Fill,
    mode: photocraft_color::ColorMode,
    bounds: Frame,
    canvas: Frame,
    stroke: bool,
) -> Option<(DeviceColor, f64, bool)> {
    use photocraft_color::ColorMode;
    use photocraft_doc::{Fill, GradientStyle};
    if let Fill::Solid(c) = fill {
        if c.mode != mode || !(0.0..=1.0).contains(&c.alpha) || !c.c.iter().all(|v| (0.0..=1.0).contains(v)) {
            return None;
        }
        return Some((super::shapes::device_color(c.c, mode)?, f64::from(c.alpha), false));
    }
    // A native RGB ramp is interpolated in the same component space as its pixels.
    if mode != ColorMode::Rgb {
        return None;
    }
    let photocraft_vector::Paint::Gradient { stops, midpoints, opacity_stops, style, layout, reverse, dither, frame } =
        photocraft_vector::Paint::from_fill(fill, bounds, canvas)
    else {
        return None;
    };
    let alpha = stops.first()?.1[3];
    if dither
        || !(0.0..=1.0).contains(&alpha)
        || stops.len() > 4096
        || stops.iter().any(|(t, c)| !(0.0..=1.0).contains(t) || c[3] != alpha || !c[..3].iter().all(|v| (0.0..=1.0).contains(v)))
        || opacity_stops.iter().any(|(_, a)| *a != 1.0)
        || stops.windows(2).any(|p| p[0].0 >= p[1].0)
    {
        return None;
    }
    let (angle, scale, offset) = layout;
    let (sin, cos) = f64::from(angle).to_radians().sin_cos();
    let w = (frame.2 - frame.0).max(1.0);
    let h = (frame.3 - frame.1).max(1.0);
    let cx = frame.0 + (0.5 + f64::from(offset.0)) * w;
    let cy = frame.1 + (0.5 + f64::from(offset.1)) * h;
    let scale = f64::from(scale.max(1e-3));
    let coords = match style {
        GradientStyle::Linear => {
            let half = (w / cos.abs().max(1e-6)).min(h / sin.abs().max(1e-6)).max(1.0) * scale / 2.0;
            vec![cx + 0.5 - cos * half, cy + 0.5 + sin * half, cx + 0.5 + cos * half, cy + 0.5 - sin * half]
        }
        GradientStyle::Radial => vec![cx, cy, 0.0, cx, cy, (cos * w).hypot(sin * h).max(1.0) * scale / 2.0],
        _ => return None,
    };
    if !coords.iter().all(|v| v.is_finite()) {
        return None;
    }
    let rgb = |c: [f32; 4]| c[..3].iter().copied().map(f64::from).collect::<Vec<_>>();
    let mut ramp = vec![(0.0, rgb(stops.first()?.1))];
    for (i, pair) in stops.windows(2).enumerate() {
        let [(t0, a), (t1, b)] = pair else { return None };
        if *t0 > 0.0 {
            ramp.push((f64::from(*t0), rgb(*a)));
        }
        let midpoint = midpoints.get(i).copied().unwrap_or(0.5).clamp(0.05, 0.95);
        if !midpoint.is_finite() {
            return None;
        }
        ramp.push((f64::from(*t0) + f64::from(midpoint) * (f64::from(*t1) - f64::from(*t0)), rgb(std::array::from_fn(|i| (a[i] + b[i]) * 0.5))));
    }
    let (last_t, last) = *stops.last()?;
    if (0.0..1.0).contains(&last_t) && last_t > 0.0 {
        ramp.push((f64::from(last_t), rgb(last)));
    }
    ramp.push((1.0, rgb(last)));
    if reverse {
        ramp.reverse();
        for (t, _) in &mut ramp {
            *t = 1.0 - *t;
        }
    }
    art.gradient(Gradient { coords, matrix: Affine::IDENTITY, stops: ramp }, stroke);
    Some((DeviceColor::Rgb([0.0; 3]), f64::from(alpha), true))
}
