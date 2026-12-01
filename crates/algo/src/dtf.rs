//! Measurements of the final DTF raster. These checks never change the pixels.
use photocraft_raster::Interrupt;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Category {
    Fragment,
    LowAlpha,
    ThinStroke,
    NarrowGap,
    SmallHole,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Issue {
    pub id: usize,
    pub category: Category,
    /// Exclusive pixel bounds in the exported image.
    pub bounds: [u32; 4],
    pub measure_mm: f64,
    pub area_mm2: Option<f64>,
    pub pixels: u64,
    pub component: Option<ComponentMetrics>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComponentMetrics {
    pub mean_alpha: f64,
    pub maximum_alpha: f64,
    pub perimeter_mm: f64,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub histogram: [u64; 16],
    pub transparent: u64,
    pub partial: u64,
    pub bounds: Option<[u32; 4]>,
    pub issues: Vec<Issue>,
    pub issue_limit_reached: bool,
}

const MAX_ISSUES: usize = 1024;

impl Report {
    fn issue(&mut self, category: Category, bounds: [u32; 4], measure_mm: f64, area_mm2: Option<f64>, pixels: u64, component: Option<ComponentMetrics>) {
        if self.issues.len() == MAX_ISSUES {
            self.issue_limit_reached = true;
        } else {
            self.issues.push(Issue { id: self.issues.len() + 1, category, bounds, measure_mm, area_mm2, pixels, component });
        }
    }
}

#[derive(Clone, Copy)]
struct Component {
    bounds: [u32; 4],
    pixels: u64,
    max_alpha: u8,
    sum_alpha: u64,
    perimeter: u64,
}

impl Component {
    fn merge(&mut self, other: Self) {
        self.bounds = union(self.bounds, other.bounds);
        self.pixels += other.pixels;
        self.max_alpha = self.max_alpha.max(other.max_alpha);
        self.sum_alpha += other.sum_alpha;
        self.perimeter += other.perimeter;
    }
}

fn union(a: [u32; 4], b: [u32; 4]) -> [u32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

type Run = (usize, usize, usize);

fn root(nodes: &mut [(usize, Component)], mut id: usize) -> usize {
    while nodes[id].0 != id {
        let parent = nodes[id].0;
        nodes[id].0 = nodes[parent].0;
        id = parent;
    }
    id
}

/// Two rows of run-length labels find 8-connected artwork and 4-connected transparent holes.
/// Completed components are reported immediately so a long print does not retain every label.
fn fragments(
    raster: &[u8],
    size: [usize; 2],
    mm_per_pixel: f64,
    thresholds: Thresholds,
    holes: bool,
    report: &mut Report,
    ctl: &Interrupt<'_>,
) -> Result<(), String> {
    let [width, height] = size;
    let selected = |alpha| if holes { alpha < 128 } else { alpha > 0 };
    let memory = || "Insufficient memory for DTF component analysis".to_owned();
    let mut nodes = Vec::<(usize, Component)>::new();
    let mut previous = Vec::<Run>::new();
    let mut current = Vec::<Run>::new();
    let mut active = Vec::<(usize, Component)>::new();
    let mut next = Vec::new();
    let runs = width.div_ceil(2);
    nodes.try_reserve(runs * 2).map_err(|_| memory())?;
    active.try_reserve(runs).map_err(|_| memory())?;
    previous.try_reserve(runs).map_err(|_| memory())?;
    current.try_reserve(runs).map_err(|_| memory())?;
    next.try_reserve(runs * 2).map_err(|_| memory())?;
    let mut record = |component: Component| {
        let b = component.bounds;
        let size = f64::from((b[2] - b[0]).max(b[3] - b[1])) * mm_per_pixel;
        let area = component.pixels as f64 * mm_per_pixel * mm_per_pixel;
        let metrics = ComponentMetrics {
            mean_alpha: component.sum_alpha as f64 / (255.0 * component.pixels as f64),
            maximum_alpha: f64::from(component.max_alpha) / 255.0,
            perimeter_mm: component.perimeter as f64 * mm_per_pixel,
        };
        if holes {
            let outside = b[0] == 0 || b[1] == 0 || b[2] == width as u32 || b[3] == height as u32;
            if !outside && size < thresholds.gap_mm {
                report.issue(Category::SmallHole, b, size, Some(area), component.pixels, None);
            }
        } else if component.max_alpha <= thresholds.low_alpha {
            report.issue(Category::LowAlpha, b, size, Some(area), component.pixels, Some(metrics));
        } else if size < thresholds.detail_mm {
            report.issue(Category::Fragment, b, size, Some(area), component.pixels, Some(metrics));
        }
    };
    for (y, row) in raster.chunks_exact(width * 4).enumerate() {
        ctl.check().map_err(|e| e.to_string())?;
        label_row(row, y, usize::from(!holes), selected, &previous, &mut nodes, &mut current);
        next.clear();
        next.resize(nodes.len(), None);
        active.clear();
        for run in &mut current {
            let ancestor = root(&mut nodes, run.2);
            if next[ancestor].is_none() {
                let id = active.len();
                next[ancestor] = Some(id);
                active.push((id, nodes[ancestor].1));
            }
            run.2 = next[ancestor].ok_or_else(memory)?;
        }
        for (id, &(parent, component)) in nodes.iter().enumerate() {
            if parent == id && next[id].is_none() {
                record(component);
            }
        }
        std::mem::swap(&mut nodes, &mut active);
        // Keep capacity for both rows after the swap.
        active.clear();
        nodes.try_reserve(runs).map_err(|_| memory())?;
        std::mem::swap(&mut previous, &mut current);
        current.clear();
    }
    for (_, component) in nodes {
        record(component);
    }
    Ok(())
}

fn label_row(
    row: &[u8],
    y: usize,
    diagonal: usize,
    selected: impl Fn(u8) -> bool,
    previous: &[Run],
    nodes: &mut Vec<(usize, Component)>,
    current: &mut Vec<Run>,
) {
    let width = row.len() / 4;
    let mut x = 0;
    let mut old = 0;
    while x < width {
        if !selected(row[x * 4 + 3]) {
            x += 1;
            continue;
        }
        let begin = x;
        let mut max_alpha = 0;
        let mut sum_alpha = 0;
        while x < width && selected(row[x * 4 + 3]) {
            let alpha = row[x * 4 + 3];
            max_alpha = max_alpha.max(alpha);
            sum_alpha += u64::from(alpha);
            x += 1;
        }
        let mut component = Component {
            bounds: [begin as u32, y as u32, x as u32, y as u32 + 1],
            pixels: (x - begin) as u64,
            max_alpha,
            sum_alpha,
            perimeter: 2 * (x - begin) as u64 + 2,
        };
        let id = nodes.len();
        // Publish the new root before an adjacent run can follow a parent link to it.
        nodes.push((id, component));
        while previous.get(old).is_some_and(|r| r.1 + diagonal <= begin) {
            old += 1;
        }
        for &(left, right, other) in &previous[old..] {
            if left >= x + diagonal {
                break;
            }
            let ancestor = root(nodes, other);
            if ancestor != id {
                component.merge(nodes[ancestor].1);
                nodes[ancestor].0 = id;
            }
            component.perimeter -= 2 * x.min(right).saturating_sub(begin.max(left)) as u64;
        }
        nodes[id].1 = component;
        current.push((begin, x, id));
    }
}

#[derive(Clone, Copy)]
pub struct Thresholds {
    pub detail_mm: f64,
    pub stroke_mm: f64,
    pub gap_mm: f64,
    pub low_alpha: u8,
}

/// Detect persistent narrow runs in two orthogonal directions. A run must be bounded on both
/// ends, and have matching support on adjacent scanlines. This excludes the open outside and
/// most isolated corner pixels. Oblique measurements are approximate.
fn narrow_runs(
    raster: &[u8],
    size: [usize; 2],
    scale: f64,
    thresholds: Thresholds,
    vertical: bool,
    report: &mut Report,
    ctl: &Interrupt<'_>,
) -> Result<(), String> {
    let [width, height] = size;
    let (along, across) = if vertical { (height, width) } else { (width, height) };
    let solid = |x: usize, y: usize| {
        let index = if vertical { x * width + y } else { y * width + x };
        raster[index * 4 + 3] >= 128
    };
    let mut regions: [Option<Region>; 2] = [None; 2];
    for y in 1..across.saturating_sub(1) {
        ctl.check().map_err(|e| e.to_string())?;
        let mut start = 0;
        while start < along {
            let ink = solid(start, y);
            let mut end = start + 1;
            while end < along && solid(end, y) == ink {
                end += 1;
            }
            let length = end - start;
            let measure = length as f64 * scale;
            let index = usize::from(!ink);
            let threshold = if ink { thresholds.stroke_mm } else { thresholds.gap_mm };
            let middle = start + length / 2;
            if (ink || start > 0 && end < along)
                && measure < threshold
                && solid(middle, y - 1) == ink
                && solid(middle, y + 1) == ink
                && (ink || solid(start - 1, y - 1) && solid(end, y + 1))
            {
                let b = if vertical { [y as u32, start as u32, y as u32 + 1, end as u32] } else { [start as u32, y as u32, end as u32, y as u32 + 1] };
                let entry = &mut regions[index];
                if let Some((bounds, minimum, pixels)) = entry.as_mut() {
                    let nearby = bounds[0] <= b[2] && b[0] <= bounds[2] && bounds[1] <= b[3] && b[1] <= bounds[3];
                    if nearby {
                        *bounds = union(*bounds, b);
                        *minimum = minimum.min(measure);
                        *pixels += length as u64;
                        start = end;
                        continue;
                    }
                    let category = if ink { Category::ThinStroke } else { Category::NarrowGap };
                    report.issue(category, *bounds, *minimum, None, *pixels, None);
                }
                *entry = Some((b, measure, length as u64));
            }
            start = end;
        }
    }
    for (entry, category) in regions.into_iter().zip([Category::ThinStroke, Category::NarrowGap]) {
        if let Some((bounds, measure, pixels)) = entry {
            report.issue(category, bounds, measure, None, pixels, None);
        }
    }
    Ok(())
}

/// Supplement orthogonal runs with Euclidean ridges along the two diagonal directions.
/// Each tile reads the radius required by its physical threshold, so the EDT sees the
/// same neighbouring seeds on either side of a tile boundary.
fn diagonal_ridges(rgba: &[u8], size: [usize; 2], scale: f64, thresholds: Thresholds, report: &mut Report, ctl: &Interrupt<'_>) -> Result<(), String> {
    const TILE: usize = 256;
    const MAX_HALO: usize = 64;
    let [width, height] = size;
    for (category, ink, threshold) in [(Category::ThinStroke, true, thresholds.stroke_mm), (Category::NarrowGap, false, thresholds.gap_mm)] {
        // Wider measurements still go through the orthogonal scan. Bounding the halo keeps
        // diagonal analysis at a predictable memory cost even for extreme custom thresholds.
        let radius = ((threshold / scale / 2.0).ceil() as usize).saturating_add(2);
        let halo = radius.clamp(2, MAX_HALO);
        if threshold <= scale {
            continue;
        }
        let mut mask = Vec::new();
        mask.try_reserve_exact((TILE + 2 * halo).pow(2)).map_err(|_| "Insufficient memory for diagonal DTF analysis")?;
        for ty in (0..height).step_by(TILE) {
            for tx in (0..width).step_by(TILE) {
                ctl.check().map_err(|error| error.to_string())?;
                let [cw, ch] = [(width - tx).min(TILE), (height - ty).min(TILE)];
                let [tw, th] = [cw + 2 * halo, ch + 2 * halo];
                fill_diagonal_mask(&mut mask, rgba, size, [tx, ty], [tw, th], halo, ink);
                if let Some((bounds, minimum, count)) = diagonal_tile(&mask, [tw, th], [tx, ty], halo, scale, threshold) {
                    let covered = report.issues.iter().any(|issue| {
                        issue.category == category
                            && issue.bounds[0] <= bounds[0]
                            && issue.bounds[1] <= bounds[1]
                            && issue.bounds[2] >= bounds[2]
                            && issue.bounds[3] >= bounds[3]
                    });
                    if !covered {
                        report.issue(category, bounds, minimum, None, count, None);
                    }
                }
            }
            ctl.check().map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

type Region = ([u32; 4], f64, u64);

fn fill_diagonal_mask(mask: &mut Vec<bool>, rgba: &[u8], size: [usize; 2], origin: [usize; 2], tile: [usize; 2], halo: usize, ink: bool) {
    let [width, height] = size;
    mask.clear();
    for y in 0..tile[1] {
        for x in 0..tile[0] {
            let x = (origin[0] + x).checked_sub(halo);
            let y = (origin[1] + y).checked_sub(halo);
            let covered = x.zip(y).filter(|&(x, y)| x < width && y < height).is_some_and(|(x, y)| rgba[(y * width + x) * 4 + 3] >= 128);
            mask.push(covered != ink);
        }
    }
}

fn diagonal_tile(mask: &[bool], tile: [usize; 2], origin: [usize; 2], halo: usize, scale: f64, threshold: f64) -> Option<Region> {
    if mask.iter().all(|&seed| seed) || mask.iter().all(|&seed| !seed) {
        return None;
    }
    let [tw, th] = tile;
    let distances = crate::selection::edt(mask, tw, th);
    let mut region: Option<Region> = None;
    for y in halo..th - halo {
        for x in halo..tw - halo {
            let i = y * tw + x;
            let d = distances[i];
            let measured = (2.0 * f64::from(d) - 1.0) * scale;
            if d == 0.0 || measured >= threshold || d >= (halo - 1) as f32 || !is_ridge(mask, &distances, tw, halo, i) {
                continue;
            }
            let px = (origin[0] + x - halo) as u32;
            let py = (origin[1] + y - halo) as u32;
            let b = [px, py, px + 1, py + 1];
            if let Some((bounds, minimum, count)) = &mut region {
                *bounds = union(*bounds, b);
                *minimum = minimum.min(measured);
                *count += 1;
            } else {
                region = Some((b, measured, 1));
            }
        }
    }
    region
}

fn is_ridge(mask: &[bool], distances: &[f32], tw: usize, halo: usize, i: usize) -> bool {
    let d = distances[i];
    // The ridge needs support along both sides of the tangent. Along its normal measure
    // opposing edges so a small distance at the outside of a long wall does not count.
    [(tw + 1, tw - 1), (tw - 1, tw + 1)].into_iter().any(|(normal, tangent)| {
        if distances[i - normal] >= d || distances[i + normal] >= d || distances[i - tangent] + 0.01 < d || distances[i + tangent] + 0.01 < d {
            return false;
        }
        let reach = (f64::from(d).ceil() as usize + 1).min(halo);
        (1..=reach).any(|step| mask[i - step * normal]) && (1..=reach).any(|step| mask[i + step * normal])
    })
}

pub fn analyze(rgba: &[u8], size: [u32; 2], ppm: u32, thresholds: Thresholds, ctl: &Interrupt<'_>) -> Result<Report, String> {
    if [thresholds.detail_mm, thresholds.stroke_mm, thresholds.gap_mm].iter().any(|t| !t.is_finite() || *t < 0.0) {
        return Err("Invalid DTF measurement threshold".into());
    }
    let [width, height] = size.map(|v| v as usize);
    if width == 0 || height == 0 || ppm == 0 || width.checked_mul(height).and_then(|n| n.checked_mul(4)) != Some(rgba.len()) {
        return Err("Invalid DTF analysis raster".into());
    }
    let mut report = Report { histogram: [0; 16], transparent: 0, partial: 0, bounds: None, issues: Vec::new(), issue_limit_reached: false };
    report.issues.try_reserve(MAX_ISSUES).map_err(|_| "Insufficient memory for DTF issues")?;
    for (y, row) in rgba.chunks_exact(width * 4).enumerate() {
        ctl.check().map_err(|e| e.to_string())?;
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            let alpha = pixel[3];
            report.histogram[usize::from(alpha / 16)] += 1;
            if alpha == 0 {
                report.transparent += 1;
                continue;
            }
            report.partial += u64::from(alpha < 255);
            let b = [x as u32, y as u32, x as u32 + 1, y as u32 + 1];
            report.bounds = Some(report.bounds.map_or(b, |old| union(old, b)));
        }
    }
    let scale = 1000.0 / f64::from(ppm);
    fragments(rgba, [width, height], scale, thresholds, false, &mut report, ctl)?;
    if thresholds.gap_mm > scale {
        fragments(rgba, [width, height], scale, thresholds, true, &mut report, ctl)?;
    }
    for (i, vertical) in [false, true].into_iter().enumerate() {
        narrow_runs(rgba, [width, height], scale, thresholds, vertical, &mut report, ctl)?;
        ctl.progress((i + 1) as f32 / 3.0);
    }
    diagonal_ridges(rgba, [width, height], scale, thresholds, &mut report, ctl)?;
    ctl.progress(1.0);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_detached_low_alpha_and_a_bounded_gap() {
        let mut rgba = vec![0; 20 * 14 * 4];
        for y in 3..11 {
            for x in [4, 5, 6, 8, 9, 10] {
                rgba[(y * 20 + x) * 4 + 3] = 255;
            }
        }
        rgba[(20 + 17) * 4 + 3] = 4;
        rgba[(40 + 18) * 4 + 3] = 5;
        let report = analyze(&rgba, [20, 14], 10_000, Thresholds { detail_mm: 0.3, stroke_mm: 0.35, gap_mm: 0.2, low_alpha: 6 }, &Interrupt::NONE)
            .expect("valid test raster");
        assert!(report.issues.iter().any(|i| i.category == Category::LowAlpha && i.pixels == 2));
        assert!(report.issues.iter().any(|i| i.category == Category::NarrowGap && i.bounds[0] == 7));
        assert!(report.issues.iter().any(|i| i.category == Category::ThinStroke));
    }

    #[test]
    fn measurements_scale_with_ppi_and_find_closed_holes() {
        for ppm in [6_000, 12_000, 24_000] {
            let px_per_mm = ppm / 1000;
            let size = 8 * px_per_mm;
            let scale = px_per_mm / 3;
            let mut rgba = vec![0; (size * size * 4) as usize];
            let mut ink = |x: u32, y: u32| rgba[((y * size + x) * 4 + 3) as usize] = 255;
            for y in (px_per_mm)..(7 * px_per_mm) {
                for x in px_per_mm..(px_per_mm + scale) {
                    ink(x, y);
                }
            }
            for y in (3 * px_per_mm)..(6 * px_per_mm) {
                for x in (3 * px_per_mm)..(6 * px_per_mm) {
                    if x >= 4 * px_per_mm && x < 4 * px_per_mm + scale && y >= 4 * px_per_mm && y < 4 * px_per_mm + scale {
                        continue;
                    }
                    ink(x, y);
                }
            }
            let params = Thresholds { detail_mm: 0.5, stroke_mm: 0.5, gap_mm: 0.5, low_alpha: 6 };
            let report = analyze(&rgba, [size, size], ppm, params, &Interrupt::NONE).expect("valid test raster");
            for category in [Category::SmallHole, Category::ThinStroke] {
                let issue = report.issues.iter().find(|issue| issue.category == category).expect("expected finding");
                assert!((issue.measure_mm - 1.0 / 3.0).abs() < 0.001, "{ppm}: {issue:?}");
            }
        }
    }

    #[test]
    fn detects_diagonal_thin_strokes_across_analysis_tiles() {
        let side = 270;
        let mut rgba = vec![0; side * side * 4];
        for y in 240..268 {
            rgba[(y * side + y) * 4 + 3] = 255;
        }
        let params = Thresholds { detail_mm: 0.5, stroke_mm: 0.5, gap_mm: 0.5, low_alpha: 6 };
        let report = analyze(&rgba, [side as u32; 2], 12_000, params, &Interrupt::NONE).expect("valid test raster");
        assert!(report.issues.iter().any(|issue| issue.category == Category::ThinStroke && issue.bounds[0] < 256));
        assert!(report.issues.iter().any(|issue| issue.category == Category::ThinStroke && issue.bounds[2] > 256));
    }
}
