//! Faithful vector subset for PDF shape export; unsupported shapes use raster fallback.

use craft_pdf::write_raster::{ContentFillRule, ContentPath, ContentStroke, DeviceColor, PathElement};
use photocraft_color::ColorMode;
use photocraft_doc::{Fill, FillRule, LineCap, LineJoin, PathOp, ShapeLayer, StrokeAlign};

/// Convert a directly representable PhotoCraft shape to neutral vector geometry.
pub(super) fn shape_content(layer: &ShapeLayer, mode: ColorMode) -> Option<ContentPath> {
    if layer.has_soft_mask() || layer.path.inverted || layer.path.subpaths.is_empty() {
        return None;
    }
    if layer.fill.is_none() && layer.stroke.is_none() {
        return None;
    }
    let channels = match mode {
        ColorMode::Rgb => 3,
        ColorMode::Grayscale => 1,
        ColorMode::Cmyk => 4,
        _ => return None,
    };
    let mut fill_color = None;
    if let Some(fill) = &layer.fill {
        let Fill::Solid(color) = fill else { return None };
        if color.mode != mode || !color.alpha.is_finite() || color.alpha != 1.0 || color.c[..channels].iter().any(|v| !v.is_finite()) {
            return None;
        }
        for value in color.c.iter().take(channels) {
            if !(0.0..=1.0).contains(value) {
                return None;
            }
        }
        fill_color = Some((device_color(color.c, mode)?, content_fill_rule(layer.path.fill_rule)));
    }
    let mut stroke_command = None;
    if let Some(stroke) = &layer.stroke {
        if stroke.align != StrokeAlign::Center || stroke.opacity != 1.0 || stroke.validate().is_err() || stroke.width <= 0.0 {
            return None;
        }
        let Fill::Solid(stroke_color) = &stroke.paint else { return None };
        if stroke_color.mode != mode || stroke_color.alpha != 1.0 || !stroke_color.alpha.is_finite() {
            return None;
        }
        for value in stroke_color.c.iter().take(channels) {
            if !value.is_finite() || !(0.0..=1.0).contains(value) {
                return None;
            }
        }
        let cap = match stroke.cap {
            LineCap::Butt => 0,
            LineCap::Round => 1,
            LineCap::Square => 2,
        };
        let join = match stroke.join {
            LineJoin::Miter => 0,
            LineJoin::Round => 1,
            LineJoin::Bevel => 2,
        };
        stroke_command = Some(ContentStroke {
            color: device_color(stroke_color.c, mode)?,
            width: f64::from(stroke.width),
            cap,
            join,
            miter_limit: f64::from(stroke.miter_limit),
            dashes: stroke.dashes.iter().map(|dash| f64::from(dash * stroke.width)).collect(),
            dash_offset: f64::from(stroke.dash_offset * stroke.width),
        });
    }
    let elements = path_elements(&layer.path.subpaths, fill_color.is_some())?;
    // The print exporter resolves Boolean fill geometry separately from native stroke geometry.

    Some(ContentPath { elements, fill: fill_color, stroke: stroke_command })
}

/// PDF compound paths support joined contours; other fill components use boolean operations.
pub(super) fn path_elements(subpaths: &[photocraft_doc::Subpath], fill: bool) -> Option<Vec<PathElement>> {
    let mut elements = Vec::new();
    for (index, subpath) in subpaths.iter().enumerate() {
        if subpath.knots.len() < 2 || (fill && index > 0 && subpath.op != PathOp::Join) {
            return None;
        }
        let first = subpath.knots.first()?;
        if !point_finite(first.anchor) {
            return None;
        }
        elements.push(PathElement::MoveTo([first.anchor.x, first.anchor.y]));
        for segment in subpath.segments() {
            if segment.iter().any(|p| !point_finite(*p)) {
                return None;
            }
            elements.push(PathElement::CubicTo([segment[1].x, segment[1].y], [segment[2].x, segment[2].y], [segment[3].x, segment[3].y]));
        }
        if subpath.closed {
            elements.push(PathElement::Close);
        }
    }
    Some(elements)
}

pub(super) fn device_color(values: [f32; 4], mode: ColorMode) -> Option<DeviceColor> {
    Some(match mode {
        ColorMode::Grayscale => DeviceColor::Gray(f64::from(values[0])),
        ColorMode::Rgb => DeviceColor::Rgb([f64::from(values[0]), f64::from(values[1]), f64::from(values[2])]),
        ColorMode::Cmyk => DeviceColor::Cmyk([f64::from(values[0]), f64::from(values[1]), f64::from(values[2]), f64::from(values[3])]),
        _ => return None,
    })
}

pub(super) fn content_fill_rule(rule: FillRule) -> ContentFillRule {
    match rule {
        FillRule::NonZero => ContentFillRule::NonZero,
        FillRule::EvenOdd => ContentFillRule::EvenOdd,
    }
}

#[cfg(test)]
fn shape_path(layer: &ShapeLayer, mode: ColorMode) -> Option<String> {
    let path = shape_content(layer, mode)?;
    craft_pdf::write_raster::encode_vector_content(&craft_pdf::write_raster::VectorContent { operations: vec![craft_pdf::write_raster::ContentOp::Path(path)] })
}

fn point_finite(p: photocraft_geom::Point) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;
    use photocraft_doc::{Knot, Path, Subpath};
    use photocraft_geom::Point;

    #[test]
    fn closed_cubic_emits_path_and_fill() {
        let layer = ShapeLayer {
            fill: Some(Fill::Solid(photocraft_color::Color::rgb(1.0, 0.0, 0.0))),
            path: Path::new(vec![Subpath {
                closed: true,
                knots: vec![Knot::smooth(Point::new(0.0, 0.0), Point::new(-1.0, 0.0), Point::new(1.0, 0.0)), Knot::corner(10.0, 0.0)],
                ..Subpath::default()
            }]),
            ..Default::default()
        };
        let pdf = shape_path(&layer, ColorMode::Rgb).unwrap();
        assert!(pdf.contains("1 0 10 0 10 0 c"));
        assert!(pdf.ends_with("h\nf\n"));
    }

    #[test]
    fn open_path_stays_open_when_stroked() {
        let layer = ShapeLayer {
            stroke: Some(photocraft_doc::ShapeStroke::default()),
            path: Path::new(vec![Subpath::polyline(&[(10.0, 20.0), (30.0, 40.0)])]),
            ..Default::default()
        };
        let pdf = shape_path(&layer, ColorMode::Rgb).unwrap();
        assert!(pdf.ends_with("10 20 m\n10 20 30 40 30 40 c\nS\n"));
        assert!(shape_path(&layer, ColorMode::Cmyk).is_none());
    }

    #[test]
    fn joined_contours_share_one_fill() {
        let mut layer = ShapeLayer {
            fill: Some(Fill::Solid(photocraft_color::Color::BLACK)),
            path: Path {
                fill_rule: FillRule::EvenOdd,
                subpaths: vec![
                    Subpath::polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)]),
                    Subpath::polygon(&[(4.0, 1.0), (9.0, 1.0), (9.0, 6.0)]).with_op(PathOp::Join),
                ],
                ..Default::default()
            },
            ..Default::default()
        };
        let pdf = shape_path(&layer, ColorMode::Rgb).unwrap();
        assert_eq!(pdf.matches("h\n").count(), 2);
        assert!(pdf.ends_with("f*\n"));
        layer.path.subpaths[1].op = PathOp::Combine;
        assert!(shape_path(&layer, ColorMode::Rgb).is_none());
    }

    #[test]
    fn centered_stroke_keeps_its_width_color_and_dash_pattern() {
        let layer = ShapeLayer {
            fill: Some(Fill::Solid(photocraft_color::Color::rgb(1.0, 0.0, 0.0))),
            path: Path::new(vec![Subpath::polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)])]),
            stroke: Some(photocraft_doc::ShapeStroke { width: 2.0, dashes: vec![2.0, 1.0], ..Default::default() }),
            ..Default::default()
        };
        let ops = shape_path(&layer, ColorMode::Rgb).unwrap();
        assert!(ops.contains("0 0 0 RG\n"));
        assert!(ops.contains("2 w 0 J 0 j 100 M\n[4 2 ] 0 d\n"));
        assert!(ops.ends_with("h\nB\n"));
        let inside = ShapeLayer { stroke: Some(photocraft_doc::ShapeStroke { align: StrokeAlign::Inside, ..Default::default() }), ..layer };
        assert!(shape_path(&inside, ColorMode::Rgb).is_none());
    }

    #[test]
    fn stroke_only_emits_stroke_operator() {
        let layer = ShapeLayer {
            path: Path::new(vec![Subpath::polygon(&[(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)])]),
            stroke: Some(photocraft_doc::ShapeStroke { width: 1.0, ..Default::default() }),
            ..Default::default()
        };
        let ops = shape_path(&layer, ColorMode::Rgb).unwrap();
        assert!(!ops.contains("rg\n"));
        assert!(ops.contains("0 0 0 RG\n"));
        assert!(ops.ends_with("h\nS\n"));
    }
}

/// Keep the source curves for simple fills. Resolve separate Photoshop components when their
/// Boolean operators cannot be written as one PDF compound path.
pub(super) fn fill_elements(path: &photocraft_doc::Path) -> Option<(Vec<PathElement>, ContentFillRule)> {
    if let Some(elements) = path_elements(&path.subpaths, true) {
        return Some((elements, content_fill_rule(path.fill_rule)));
    }
    use vectorcraft_geom::{BezPath, FillRule as Rule, PathData, PathEl, Point};
    let components = path.components();
    let knots = path.subpaths.iter().try_fold(0usize, |n, s| n.checked_add(s.knots.len()))?;
    if components.len() > 128 || knots > 4096 {
        return None;
    }
    let rule = match path.fill_rule {
        FillRule::EvenOdd => Rule::EvenOdd,
        FillRule::NonZero => Rule::NonZero,
    };
    let mut operands = Vec::new();
    let mut ops = Vec::new();
    for component in components {
        ops.push(path.effective_op(component.start));
        let geometry = path_elements(path.subpaths.get(component)?, false)?;
        let mut bez = BezPath::new();
        for element in geometry {
            let pt = |[x, y]: [f64; 2]| Point::new(x, y);
            match element {
                PathElement::MoveTo(p) => bez.move_to(pt(p)),
                PathElement::LineTo(p) => bez.line_to(pt(p)),
                PathElement::CubicTo(a, b, c) => bez.curve_to(pt(a), pt(b), pt(c)),
                PathElement::Close => bez.close_path(),
            }
        }
        operands.push(PathData::from_bezpath(&bez));
    }
    let operands: Vec<_> = operands.iter().map(|operand| (operand, rule)).collect();
    let region = vectorcraft_pathops::try_boolean_n(&operands, |inside| {
        ops.iter().zip(inside).fold(false, |area, (op, &b)| match op {
            PathOp::Combine | PathOp::Join => area || b,
            PathOp::Subtract => area && !b,
            PathOp::Intersect => area && b,
            PathOp::Exclude => area ^ b,
        })
    })
    .ok()?
    .to_bezpath();
    let point = |p: Point| [p.x, p.y];
    let elements = region
        .elements()
        .iter()
        .map(|el| match *el {
            PathEl::MoveTo(p) => Some(PathElement::MoveTo(point(p))),
            PathEl::LineTo(p) => Some(PathElement::LineTo(point(p))),
            PathEl::CurveTo(a, b, c) => Some(PathElement::CubicTo(point(a), point(b), point(c))),
            PathEl::ClosePath => Some(PathElement::Close),
            PathEl::QuadTo(..) => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some((elements, ContentFillRule::EvenOdd))
}
