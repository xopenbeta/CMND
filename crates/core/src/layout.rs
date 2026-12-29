//! Cell geometry for the metric view.
//!
//! The layout is a weighted Voronoi (power) diagram, following the geometry
//! approach of Rake (https://github.com/JonasJoe233/rake-mac, MIT): every cell
//! has an area-proportional target, sites are relaxed to their cell centroids
//! while their power weights track those targets, and the resulting convex
//! polygons are simplified and corner-rounded.
//!
//! Unlike a drop packing of circles, this tessellates the whole canvas: cells
//! share boundaries like tissue, and a changing value changes area instead of
//! making a cell disappear into an empty corner. Within that tessellation,
//! larger cells are softly pulled toward higher vertical slots so the biggest
//! consumers gather near the top without becoming a strict sorted grid.

use std::f32::consts::PI;

use crate::metric::CellItem;
use crate::tuning::{
    AREA_MARGIN, CELL_GAP, CELL_MERGE_EDGE, CORNER_RADIUS_MAX, CORNER_RADIUS_RATIO,
    CORNER_SEGMENTS, MAX_CELL_SIDES, MIN_CELL_AREA, MIN_CELL_SIDES, RELAX_CHECK_INTERVAL,
    RELAX_ITERATIONS, RELAX_TOLERANCE, TOP_BIAS, TOP_BIAS_PHASE, TOP_BIAS_SETTLE_FACTOR,
    WEIGHT_GAIN_MAX, WEIGHT_GAIN_MIN, WEIGHT_INITIAL_RATIO, WEIGHT_MIN,
};

type Point = [f32; 2];

/// How cells are arranged and shaped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CellStyle {
    /// Current weighted Voronoi tessellation: cells cover the whole area,
    /// areas track the values, and larger cells are softly biased upward.
    #[default]
    Default,
    /// Previous gravity-packed circle pile with organic shared walls.
    Cells,
}

/// One laid-out cell. `outline` is a closed polygon relative to `center`.
/// `radius` is the style's reference radius: the equivalent-area radius for
/// the default style, and the packed circle radius for the cell style.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub id: String,
    pub label: String,
    pub value: f64,
    pub center_x: f32,
    pub center_y: f32,
    pub radius: f32,
    pub outline: Vec<[f32; 2]>,
}

/// Power-diagram site: a position plus its squared-radius weight.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Site {
    x: f32,
    y: f32,
    weight: f32,
}

const MIN_POLYGON_AREA: f32 = 1e-3;
const MIN_POINT_DISTANCE: f32 = 0.25;
const SEPARATION: f32 = 1.0;
const GOLDEN_ANGLE: f32 = 2.399_963_2;

/// Lays every positive item into a rectangular area. Item areas are
/// proportional to their values (with a small visibility floor); the cells
/// tile the area with a seam and rounded corners.
///
/// The result is deterministic. Input order is preserved. Larger items are
/// softly biased toward the top, while the area fit remains the primary goal.
pub fn layout_cells(items: &[CellItem], width: f32, height: f32) -> Vec<Cell> {
    if !(width > 0.0 && height > 0.0) {
        return Vec::new();
    }
    let items: Vec<&CellItem> = items
        .iter()
        .filter(|item| item.value.is_finite() && item.value > 0.0)
        .collect();
    if items.is_empty() {
        return Vec::new();
    }

    let region = cell_region(width, height);
    let total_area = polygon_area(&region);
    if total_area <= MIN_POLYGON_AREA {
        return Vec::new();
    }

    let targets = target_areas(&items, total_area);
    let anchors = top_anchors(&items, &targets, &region);
    let mut sites = initial_sites(&items, &targets, &region);
    relax(&mut sites, &region, &targets, &anchors);
    let (min_x, max_x, min_y, max_y) = region_bounds(&region);
    for site in &mut sites {
        site.x = site.x.clamp(min_x, max_x);
        site.y = site.y.clamp(min_y, max_y);
    }
    let polygons = settled_polygons(&sites, &region);

    let mut cells = Vec::with_capacity(items.len());
    for (item, polygon) in items.iter().zip(polygons) {
        let polygon = clean_polygon(&polygon);
        if polygon.len() < 3 {
            continue;
        }
        let polygon = merge_short_edges(polygon);
        let polygon = round_corners(&polygon);
        let area = polygon_area(&polygon);
        if !area.is_finite() || area <= MIN_POLYGON_AREA || polygon.len() < 3 {
            continue;
        }
        let center = polygon_centroid(&polygon);
        let outline = polygon
            .iter()
            .map(|point| [point[0] - center[0], point[1] - center[1]])
            .collect();
        cells.push(Cell {
            id: item.id.clone(),
            label: item.label.clone(),
            value: item.value,
            center_x: center[0],
            center_y: center[1],
            radius: (area / PI).sqrt(),
            outline,
        });
    }
    cells
}

/// Lays out cells using the selected visual style. Both styles produce the
/// same [`Cell`] shape so rendering and animation stay shared.
pub fn layout_cells_with_style(
    items: &[CellItem],
    width: f32,
    height: f32,
    style: CellStyle,
) -> Vec<Cell> {
    match style {
        CellStyle::Default => layout_cells(items, width, height),
        CellStyle::Cells => crate::legacy::layout_cells(items, width, height),
    }
}

/// Rectangular drawing region, inset by [`AREA_MARGIN`] on every side.
fn cell_region(width: f32, height: f32) -> Vec<Point> {
    let margin = AREA_MARGIN;
    if width <= margin * 2.0 || height <= margin * 2.0 {
        return Vec::new();
    }
    let right = width - margin;
    let bottom = height - margin;
    vec![
        [margin, margin],
        [right, margin],
        [right, bottom],
        [margin, bottom],
    ]
}

/// Target drawing areas. Values divide the usable area; the floor follows
/// the reference's "small but still a pebble" rule, after which all shares
/// are normalized back to the available area.
fn target_areas(items: &[&CellItem], area: f32) -> Vec<f32> {
    let total: f64 = items.iter().map(|item| item.value).sum();
    let mut targets: Vec<f32> = items
        .iter()
        .map(|item| {
            let share = item.value / total * area as f64;
            (share as f32).max(MIN_CELL_AREA)
        })
        .collect();
    let sum: f32 = targets.iter().sum();
    if sum > 0.0 {
        for target in &mut targets {
            *target *= area / sum;
        }
    }
    targets
}

/// Vertical slots for a soft top-heavy arrangement. Items are ordered by
/// target area (largest first) and each slot is placed after the cumulative
/// area of everything larger, so big cells get the top band instead of just
/// the first row. The tie-breaker is the stable id.
fn top_anchors(items: &[&CellItem], targets: &[f32], region: &[Point]) -> Vec<f32> {
    let (_, _, min_y, max_y) = region_bounds(region);
    let total: f32 = targets.iter().sum();
    if total <= 0.0 {
        return vec![(min_y + max_y) * 0.5; items.len()];
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&left, &right| {
        targets[right]
            .total_cmp(&targets[left])
            .then_with(|| items[left].id.cmp(&items[right].id))
    });
    let height = max_y - min_y;
    let mut anchors = vec![min_y; items.len()];
    let mut cumulative = 0.0f32;
    for index in order {
        anchors[index] = min_y + (cumulative + targets[index] * 0.5) / total * height;
        cumulative += targets[index];
    }
    anchors
}

fn initial_sites(items: &[&CellItem], targets: &[f32], region: &[Point]) -> Vec<Site> {
    let (min_x, max_x, min_y, max_y) = region_bounds(region);
    let mut sites: Vec<Site> = items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let x = min_x + hash_unit(&item.id, 0x9e37_79b9_7f4a_7c15) * (max_x - min_x);
            let y = min_y + hash_unit(&item.id, 0xd1b5_4a32_d192_ed03) * (max_y - min_y);
            Site {
                x,
                y,
                weight: (targets[index] * WEIGHT_INITIAL_RATIO).max(WEIGHT_MIN),
            }
        })
        .collect();
    separate_sites(&mut sites, (min_x, max_x, min_y, max_y));
    sites
}

/// Two different ids can hash to the same spot (and duplicate ids always
/// do). Nudge overlapping seeds apart so every site can own a cell.
fn separate_sites(sites: &mut [Site], bounds: (f32, f32, f32, f32)) {
    let (min_x, max_x, min_y, max_y) = bounds;
    let clamp = |value: f32, low: f32, high: f32| {
        if low <= high {
            value.clamp(low, high)
        } else {
            (low + high) * 0.5
        }
    };
    let clamped_x = |x: f32| clamp(x, min_x + SEPARATION, max_x - SEPARATION);
    let clamped_y = |y: f32| clamp(y, min_y + SEPARATION, max_y - SEPARATION);
    for index in 0..sites.len() {
        for attempt in 0..16 {
            let overlaps = sites[..index].iter().any(|other| {
                let dx = sites[index].x - other.x;
                let dy = sites[index].y - other.y;
                dx * dx + dy * dy < SEPARATION * SEPARATION
            });
            if !overlaps {
                break;
            }
            let angle = index as f32 * GOLDEN_ANGLE + attempt as f32 * PI / 3.0;
            let step = 1.5 + attempt as f32;
            sites[index].x = clamped_x(sites[index].x + angle.cos() * step);
            sites[index].y = clamped_y(sites[index].y + angle.sin() * step);
        }
    }
}

/// Relax site positions to their cell centroids while adjusting the power
/// weights toward the target areas. This is the weighted Voronoi capacity
/// fit used by the reference layout (Nocaj & Brandes 2012):
///
/// * move each site to the centroid of its current cell;
/// * multiply its weight by `clamp(target / actual, gain_min, gain_max)`;
/// * cap the weight at the squared distance to the nearest other site, so a
///   site never falls outside its own cell.
fn relax(sites: &mut [Site], region: &[Point], targets: &[f32], anchors: &[f32]) {
    let count = sites.len();
    let settle_after = (RELAX_ITERATIONS as f32 * TOP_BIAS_PHASE) as usize;
    let mut areas = vec![0.0f32; count];
    let mut centroids = vec![[0.0f32; 2]; count];
    let capacity = region.len() + count + 2;
    let mut polygon = Vec::with_capacity(capacity);
    let mut scratch = Vec::with_capacity(capacity);

    for iteration in 0..RELAX_ITERATIONS {
        let bias = if iteration < settle_after {
            TOP_BIAS
        } else {
            TOP_BIAS * TOP_BIAS_SETTLE_FACTOR
        };
        for index in 0..count {
            compute_power_cell(sites, index, region, 0.0, &mut polygon, &mut scratch);
            areas[index] = polygon_area(&polygon);
            if areas[index].is_finite() && areas[index] > MIN_POLYGON_AREA {
                centroids[index] = polygon_centroid(&polygon);
            }
        }

        let mut max_error = 0.0f32;
        for index in 0..count {
            let area = areas[index];
            if area.is_finite() && area > MIN_POLYGON_AREA {
                sites[index].x = centroids[index][0];
                sites[index].y =
                    centroids[index][1] + (anchors[index] - centroids[index][1]) * bias;
                let ratio = targets[index] / area;
                max_error = max_error.max((ratio - 1.0).abs());
                let gain = ratio.clamp(WEIGHT_GAIN_MIN, WEIGHT_GAIN_MAX);
                sites[index].weight = (sites[index].weight * gain).max(WEIGHT_MIN);
            } else {
                max_error = 1.0;
                sites[index].weight = (sites[index].weight * WEIGHT_GAIN_MAX).max(WEIGHT_MIN);
            }
        }

        cap_weights(sites);

        if (iteration + 1) % RELAX_CHECK_INTERVAL == 0 && max_error <= RELAX_TOLERANCE {
            break;
        }
    }
}

/// Bound every weight by its nearest-neighbor distance squared.
fn cap_weights(sites: &mut [Site]) {
    for index in 0..sites.len() {
        let mut nearest = f32::INFINITY;
        for other in 0..sites.len() {
            if other == index {
                continue;
            }
            let dx = sites[index].x - sites[other].x;
            let dy = sites[index].y - sites[other].y;
            nearest = nearest.min(dx * dx + dy * dy);
        }
        if nearest.is_finite() {
            sites[index].weight = sites[index].weight.min(nearest.max(WEIGHT_MIN));
        }
    }
}

/// Clip one site by the power bisectors of all other sites. The one-sided
/// `gap` inset makes each neighbor retreat half the seam. Buffers are reused
/// across calls so the relaxation does not allocate for every clip.
fn compute_power_cell(
    sites: &[Site],
    index: usize,
    region: &[Point],
    gap: f32,
    polygon: &mut Vec<Point>,
    scratch: &mut Vec<Point>,
) {
    polygon.clear();
    polygon.extend_from_slice(region);
    if polygon.len() < 3 {
        return;
    }
    let site = sites[index];
    for (other_index, other) in sites.iter().enumerate() {
        if other_index == index || polygon.len() < 3 {
            continue;
        }
        let normal_x = 2.0 * (other.x - site.x);
        let normal_y = 2.0 * (other.y - site.y);
        let length = (normal_x * normal_x + normal_y * normal_y).sqrt();
        if length < 1e-6 {
            continue;
        }
        // |p - site|^2 - site.weight <= |p - other|^2 - other.weight
        let offset = (other.x * other.x + other.y * other.y - other.weight)
            - (site.x * site.x + site.y * site.y - site.weight)
            - gap * 0.5 * length;
        clip_polygon_into(polygon, normal_x, normal_y, offset, scratch);
        std::mem::swap(polygon, scratch);
        if polygon.len() < 3 {
            break;
        }
    }
}

/// Clip every site by the power bisectors of all other sites.
fn power_cells(sites: &[Site], region: &[Point], gap: f32) -> Vec<Vec<Point>> {
    let capacity = region.len() + sites.len() + 2;
    let mut polygon = Vec::with_capacity(capacity);
    let mut scratch = Vec::with_capacity(capacity);
    let mut cells = Vec::with_capacity(sites.len());
    for index in 0..sites.len() {
        compute_power_cell(sites, index, region, gap, &mut polygon, &mut scratch);
        cells.push(polygon.clone());
    }
    cells
}

/// Sutherland-Hodgman clip of a convex polygon against `a*x + b*y <= c`.
/// Only the tests need an owned result; the hot path uses
/// [`clip_polygon_into`].
#[cfg(test)]
fn clip_polygon(polygon: &[Point], a: f32, b: f32, c: f32) -> Vec<Point> {
    let mut output = Vec::with_capacity(polygon.len() + 2);
    clip_polygon_into(polygon, a, b, c, &mut output);
    output
}

/// Output buffer variant of [`clip_polygon`].
fn clip_polygon_into(polygon: &[Point], a: f32, b: f32, c: f32, output: &mut Vec<Point>) {
    output.clear();
    if polygon.is_empty() {
        return;
    }
    let mut previous = polygon[polygon.len() - 1];
    let mut previous_distance = a * previous[0] + b * previous[1] - c;
    let mut previous_inside = previous_distance <= 0.0;

    for &current in polygon {
        let current_distance = a * current[0] + b * current[1] - c;
        let current_inside = current_distance <= 0.0;
        if current_inside != previous_inside {
            let denominator = previous_distance - current_distance;
            let t = if denominator.abs() > 1e-12 {
                previous_distance / denominator
            } else {
                0.0
            };
            output.push([
                previous[0] + (current[0] - previous[0]) * t,
                previous[1] + (current[1] - previous[1]) * t,
            ]);
        }
        if current_inside {
            output.push(current);
        }
        previous = current;
        previous_distance = current_distance;
        previous_inside = current_inside;
    }
}

/// Clip every site with its own seam inset. A per-cell inset allows small
/// cells to keep a smaller seam instead of forcing the whole diagram to lose
/// its gaps.
fn power_cells_with_gaps(sites: &[Site], region: &[Point], gaps: &[f32]) -> Vec<Vec<Point>> {
    let capacity = region.len() + sites.len() + 2;
    let mut polygon = Vec::with_capacity(capacity);
    let mut scratch = Vec::with_capacity(capacity);
    let mut cells = Vec::with_capacity(sites.len());
    for index in 0..sites.len() {
        compute_power_cell(
            sites,
            index,
            region,
            gaps[index],
            &mut polygon,
            &mut scratch,
        );
        cells.push(polygon.clone());
    }
    cells
}

/// Smallest distance from a site to any neighboring power bisector. This is
/// the room available before its own seam inset would close the cell. Unlike
/// an inradius of the clipped polygon it does not count the outer cell-area
/// border, because the seam inset is only applied between neighboring cells.
fn neighbor_clearance(sites: &[Site], index: usize) -> f32 {
    let site = sites[index];
    let mut clearance = f32::INFINITY;
    for (other_index, other) in sites.iter().enumerate() {
        if other_index == index {
            continue;
        }
        let dx = other.x - site.x;
        let dy = other.y - site.y;
        let distance = (dx * dx + dy * dy).sqrt();
        if distance < 1e-6 {
            return 0.0;
        }
        let boundary = (distance * distance + site.weight - other.weight) / distance;
        clearance = clearance.min(boundary);
    }
    clearance
}

/// Build the diagram without seams first, then inset every cell by a seam
/// it can tolerate. This keeps the full `CELL_GAP` between ordinary cells,
/// shrinks it for very small cells, and avoids the old all-or-nothing
/// fallback that removed every seam at once.
fn adaptive_gap_cells(sites: &[Site], region: &[Point]) -> Option<Vec<Vec<Point>>> {
    let base = power_cells(sites, region, 0.0);
    if !all_cells_are_drawable(&base) {
        return None;
    }

    // Leave material between the new edge and the site after the inset.
    // A single site has no bisectors, so its seam value does not matter.
    let mut gaps = Vec::with_capacity(sites.len());
    for index in 0..sites.len() {
        let clearance = neighbor_clearance(sites, index);
        if clearance <= 0.0 {
            return None;
        }
        let gap = if clearance.is_finite() {
            (clearance * 0.5).min(CELL_GAP)
        } else {
            CELL_GAP
        };
        gaps.push(gap);
    }

    // The first scale should already work, but stepping it down keeps the
    // fallback robust if a rounded or near-degenerate cell needs less room.
    for scale in [1.0f32, 0.75, 0.5, 0.25, 0.125] {
        if gaps.iter().all(|gap| *gap * scale <= 0.0) {
            break;
        }
        let scaled: Vec<f32> = gaps.iter().map(|gap| gap * scale).collect();
        let polygons = power_cells_with_gaps(sites, region, &scaled);
        if all_cells_are_drawable(&polygons) {
            return Some(polygons);
        }
    }
    None
}

/// Final cells should be a tessellation. If the power diagram with the
/// requested seam leaves a site with an empty cell, first try an unweighted
/// Voronoi diagram and then nudge coincident sites apart. Only after that
/// does the layout fall back to smaller global seams.
fn settled_polygons(sites: &[Site], region: &[Point]) -> Vec<Vec<Point>> {
    if let Some(polygons) = adaptive_gap_cells(sites, region) {
        return polygons;
    }

    let flat: Vec<Site> = sites
        .iter()
        .map(|site| Site {
            weight: 0.0,
            ..*site
        })
        .collect();
    if let Some(polygons) = adaptive_gap_cells(&flat, region) {
        return polygons;
    }

    let (min_x, max_x, min_y, max_y) = region_bounds(region);
    let mut repaired = flat;
    separate_sites(&mut repaired, (min_x, max_x, min_y, max_y));
    if let Some(polygons) = adaptive_gap_cells(&repaired, region) {
        return polygons;
    }

    // Last resort for a region too small to fit every cell with the full
    // seam. Stay positive: a crowded cell that cannot fit is better dropped
    // by the caller than turning the entire diagram into a gapless mosaic.
    let mut last = Vec::new();
    for gap in [CELL_GAP, CELL_GAP * 0.5, CELL_GAP * 0.25, CELL_GAP * 0.125] {
        let polygons = power_cells(&repaired, region, gap);
        if all_cells_are_drawable(&polygons) {
            return polygons;
        }
        last = polygons;
    }
    last
}

fn all_cells_are_drawable(polygons: &[Vec<Point>]) -> bool {
    !polygons.is_empty()
        && polygons
            .iter()
            .all(|polygon| polygon.len() >= 3 && polygon_area(polygon) > MIN_POLYGON_AREA)
}

fn polygon_area(polygon: &[Point]) -> f32 {
    if polygon.len() < 3 {
        return 0.0;
    }
    let mut twice_area = 0.0f32;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        twice_area += a[0] * b[1] - b[0] * a[1];
    }
    twice_area.abs() * 0.5
}

fn polygon_perimeter(polygon: &[Point]) -> f32 {
    let mut perimeter = 0.0f32;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        perimeter += (dx * dx + dy * dy).sqrt();
    }
    perimeter
}

fn polygon_centroid(polygon: &[Point]) -> Point {
    if polygon.is_empty() {
        return [0.0, 0.0];
    }
    let mut cx = 0.0f32;
    let mut cy = 0.0f32;
    let mut twice_area = 0.0f32;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let cross = a[0] * b[1] - b[0] * a[1];
        twice_area += cross;
        cx += (a[0] + b[0]) * cross;
        cy += (a[1] + b[1]) * cross;
    }
    if twice_area.abs() < 1e-6 {
        let count = polygon.len() as f32;
        let sum = polygon.iter().fold([0.0f32, 0.0f32], |mut sum, point| {
            sum[0] += point[0];
            sum[1] += point[1];
            sum
        });
        return [sum[0] / count, sum[1] / count];
    }
    [cx / (3.0 * twice_area), cy / (3.0 * twice_area)]
}

fn region_bounds(region: &[Point]) -> (f32, f32, f32, f32) {
    region.iter().fold(
        (
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
        ),
        |(min_x, max_x, min_y, max_y), point| {
            (
                min_x.min(point[0]),
                max_x.max(point[0]),
                min_y.min(point[1]),
                max_y.max(point[1]),
            )
        },
    )
}

fn clean_polygon(polygon: &[Point]) -> Vec<Point> {
    let mut output: Vec<Point> = Vec::with_capacity(polygon.len());
    for &point in polygon {
        let duplicate = output.last().is_some_and(|last| {
            let dx = last[0] - point[0];
            let dy = last[1] - point[1];
            dx * dx + dy * dy < MIN_POINT_DISTANCE * MIN_POINT_DISTANCE
        });
        if !duplicate {
            output.push(point);
        }
    }
    if output.len() > 1 {
        let first = output[0];
        let last = output[output.len() - 1];
        let dx = first[0] - last[0];
        let dy = first[1] - last[1];
        if dx * dx + dy * dy < MIN_POINT_DISTANCE * MIN_POINT_DISTANCE {
            output.pop();
        }
    }
    output
}

/// Merge short edges while a cell still has more than the minimum number of
/// corners, then cap the corner count. Collapsing an edge to its midpoint
/// keeps the polygon convex and gives rounded corners room to breathe.
fn merge_short_edges(mut polygon: Vec<Point>) -> Vec<Point> {
    polygon = clean_polygon(&polygon);
    let mut guard = 0;
    while polygon.len() > MIN_CELL_SIDES && guard < 32 {
        let Some((index, length)) = shortest_edge(&polygon) else {
            break;
        };
        if length >= CELL_MERGE_EDGE {
            break;
        }
        polygon = merge_edge(&polygon, index);
        guard += 1;
    }
    while polygon.len() > MAX_CELL_SIDES {
        let Some((index, _)) = shortest_edge(&polygon) else {
            break;
        };
        polygon = merge_edge(&polygon, index);
    }
    polygon
}

fn shortest_edge(polygon: &[Point]) -> Option<(usize, f32)> {
    if polygon.len() < 2 {
        return None;
    }
    let mut best: Option<(usize, f32)> = None;
    for index in 0..polygon.len() {
        let a = polygon[index];
        let b = polygon[(index + 1) % polygon.len()];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let length = (dx * dx + dy * dy).sqrt();
        if best.is_none_or(|(_, best_length)| length < best_length) {
            best = Some((index, length));
        }
    }
    best
}

fn merge_edge(polygon: &[Point], index: usize) -> Vec<Point> {
    let count = polygon.len();
    let next = (index + 1) % count;
    let midpoint = [
        (polygon[index][0] + polygon[next][0]) * 0.5,
        (polygon[index][1] + polygon[next][1]) * 0.5,
    ];
    let mut output = Vec::with_capacity(count - 1);
    for (current, point) in polygon.iter().enumerate() {
        if current == next {
            continue;
        }
        if current == index {
            output.push(midpoint);
        } else {
            output.push(*point);
        }
    }
    output
}

/// Round every corner with a quadratic Bezier through the original corner.
/// The radius tracks `2 * area / perimeter` (the reference's inscribed-radius
/// estimate), so small cells do not get disproportionately large arcs.
fn round_corners(polygon: &[Point]) -> Vec<Point> {
    let count = polygon.len();
    if count < 3 {
        return polygon.to_vec();
    }
    let area = polygon_area(polygon);
    let perimeter = polygon_perimeter(polygon);
    if perimeter <= 0.0 {
        return polygon.to_vec();
    }
    let limit = (CORNER_RADIUS_RATIO * 2.0 * area / perimeter).min(CORNER_RADIUS_MAX);
    let mut output = Vec::with_capacity(count * (CORNER_SEGMENTS + 1));

    for index in 0..count {
        let previous = polygon[(index + count - 1) % count];
        let corner = polygon[index];
        let next = polygon[(index + 1) % count];
        let left = [corner[0] - previous[0], corner[1] - previous[1]];
        let right = [next[0] - corner[0], next[1] - corner[1]];
        let left_length = (left[0] * left[0] + left[1] * left[1]).sqrt();
        let right_length = (right[0] * right[0] + right[1] * right[1]).sqrt();
        if left_length < 1e-4 || right_length < 1e-4 {
            output.push(corner);
            continue;
        }
        let radius = limit.min(left_length * 0.45).min(right_length * 0.45);
        if radius < 1e-3 {
            output.push(corner);
            continue;
        }
        let start = [
            corner[0] - left[0] * radius / left_length,
            corner[1] - left[1] * radius / left_length,
        ];
        let end = [
            corner[0] + right[0] * radius / right_length,
            corner[1] + right[1] * radius / right_length,
        ];
        for segment in 0..=CORNER_SEGMENTS {
            let t = segment as f32 / CORNER_SEGMENTS as f32;
            let inverse = 1.0 - t;
            output.push([
                inverse * inverse * start[0] + 2.0 * inverse * t * corner[0] + t * t * end[0],
                inverse * inverse * start[1] + 2.0 * inverse * t * corner[1] + t * t * end[1],
            ]);
        }
    }
    clean_polygon(&output)
}

/// Stable 64-bit FNV string hash mapped into `[0, 1)`. Different salts give
/// independent x and y seeds for the same id.
fn hash_unit(id: &str, salt: u64) -> f32 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64 ^ salt;
    for byte in id.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    hash ^= hash >> 33;
    ((hash >> 40) as u32) as f32 / (1u32 << 24) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, value: f64) -> CellItem {
        CellItem {
            id: id.into(),
            label: id.into(),
            value,
        }
    }

    fn items(values: &[(&str, f64)]) -> Vec<CellItem> {
        values.iter().map(|(id, value)| item(id, *value)).collect()
    }

    fn cells(values: &[(&str, f64)], width: f32, height: f32) -> Vec<Cell> {
        layout_cells(&items(values), width, height)
    }

    fn cell_area(cell: &Cell) -> f32 {
        cell.radius * cell.radius * PI
    }

    fn signed_area(polygon: &[[f32; 2]]) -> f32 {
        let mut twice = 0.0;
        for index in 0..polygon.len() {
            let a = polygon[index];
            let b = polygon[(index + 1) % polygon.len()];
            twice += a[0] * b[1] - b[0] * a[1];
        }
        twice * 0.5
    }

    fn is_convex(polygon: &[[f32; 2]]) -> bool {
        let mut sign = 0.0f32;
        for index in 0..polygon.len() {
            let a = polygon[index];
            let b = polygon[(index + 1) % polygon.len()];
            let c = polygon[(index + 2) % polygon.len()];
            let cross = (b[0] - a[0]) * (c[1] - b[1]) - (b[1] - a[1]) * (c[0] - b[0]);
            if cross.abs() < 1e-4 {
                continue;
            }
            if sign == 0.0 {
                sign = cross;
            } else if sign * cross < 0.0 {
                return false;
            }
        }
        true
    }

    #[test]
    fn empty_input_yields_no_cells() {
        assert!(layout_cells(&[], 400.0, 300.0).is_empty());
    }

    #[test]
    fn degenerate_area_yields_no_cells() {
        let items = items(&[("a", 1.0), ("b", 2.0)]);
        assert!(layout_cells(&items, 0.0, 300.0).is_empty());
        assert!(layout_cells(&items, 400.0, -1.0).is_empty());
        assert!(layout_cells(&items, 1.0, 1.0).is_empty());
    }

    #[test]
    fn zero_and_non_finite_values_are_ignored() {
        let items = items(&[("a", 0.0), ("b", f64::NAN), ("c", f64::INFINITY)]);
        assert!(layout_cells(&items, 400.0, 300.0).is_empty());
    }

    #[test]
    fn every_positive_item_gets_a_cell_in_input_order() {
        let values = [("big", 100.0), ("mid", 30.0), ("small", 0.01)];
        let cells = cells(&values, 600.0, 400.0);
        assert_eq!(cells.len(), values.len());
        for (cell, (id, _)) in cells.iter().zip(values) {
            assert_eq!(cell.id, id);
            assert!(cell.radius > 0.0);
            assert!(cell.outline.len() >= 3);
        }
    }

    #[test]
    fn larger_value_gets_larger_cell() {
        let cells = cells(&[("small", 30.0), ("big", 70.0)], 1000.0, 600.0);
        let big = cells.iter().find(|cell| cell.id == "big").unwrap();
        let small = cells.iter().find(|cell| cell.id == "small").unwrap();
        assert!(big.radius > small.radius);
    }

    #[test]
    fn final_areas_track_the_value_ratios() {
        let values = [("a", 1.0), ("b", 2.0), ("c", 4.0), ("d", 8.0)];
        let cells = cells(&values, 900.0, 700.0);
        let areas: Vec<f32> = cells.iter().map(cell_area).collect();
        // Seams and rounded corners remove a little area from every cell,
        // but the ordering and approximate ratios must survive.
        for index in 1..areas.len() {
            assert!(areas[index] > areas[index - 1] * 1.4, "{areas:?}");
        }
        let ratio = areas[3] / areas[0];
        assert!(
            (ratio - 8.0).abs() < 1.5,
            "ratio = {ratio}, areas = {areas:?}"
        );
    }

    #[test]
    fn all_cells_stay_inside_the_area_and_are_convex() {
        let cells = cells(
            &[("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0), ("e", 5.0)],
            800.0,
            500.0,
        );
        let region = cell_region(800.0, 500.0);
        let (min_x, max_x, min_y, max_y) = region_bounds(&region);
        for cell in &cells {
            assert!(is_convex(&cell.outline), "{} is not convex", cell.id);
            for point in &cell.outline {
                let x = cell.center_x + point[0];
                let y = cell.center_y + point[1];
                assert!(x >= min_x - 0.5 && x <= max_x + 0.5, "{x} outside");
                assert!(y >= min_y - 0.5 && y <= max_y + 0.5, "{y} outside");
            }
        }
    }

    #[test]
    fn cells_do_not_overlap() {
        let cells = cells(
            &[("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0), ("e", 5.0)],
            800.0,
            500.0,
        );
        for (index, a) in cells.iter().enumerate() {
            for b in cells.iter().skip(index + 1) {
                let mut polygon = a.outline.clone();
                for point in &mut polygon {
                    point[0] += a.center_x;
                    point[1] += a.center_y;
                }
                let other: Vec<_> = b
                    .outline
                    .iter()
                    .map(|point| [point[0] + b.center_x, point[1] + b.center_y])
                    .collect();
                // A convex polygon against each edge of the other cell.
                let mut clipped = polygon;
                for edge in 0..other.len() {
                    let p = other[edge];
                    let q = other[(edge + 1) % other.len()];
                    // Keep the half-plane inside the other polygon.
                    let a_ = -(q[1] - p[1]);
                    let b_ = q[0] - p[0];
                    let c_ = a_ * p[0] + b_ * p[1];
                    clipped = clip_polygon(&clipped, a_, b_, c_);
                    if clipped.len() < 3 {
                        break;
                    }
                }
                let overlap = if clipped.len() >= 3 {
                    polygon_area(&clipped)
                } else {
                    0.0
                };
                assert!(overlap < 0.5, "{} and {} overlap by {overlap}", a.id, b.id);
            }
        }
    }

    #[test]
    fn cells_cover_most_of_the_region() {
        let cells = cells(
            &[("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0), ("e", 5.0)],
            800.0,
            500.0,
        );
        let region = cell_region(800.0, 500.0);
        let drawn: f32 = cells.iter().map(cell_area).sum();
        assert!(drawn > polygon_area(&region) * 0.7, "drawn = {drawn}");
    }

    #[test]
    fn a_single_cell_fills_the_region_with_rounded_corners() {
        let cells = cells(&[("only", 1.0)], 600.0, 400.0);
        assert_eq!(cells.len(), 1);
        let cell = &cells[0];
        let region = cell_region(600.0, 400.0);
        let expected = polygon_area(&region);
        assert!(
            cell_area(cell) > expected * 0.8,
            "area = {}",
            cell_area(cell)
        );
        assert!(is_convex(&cell.outline));
        // A rounded rectangle has no vertex exactly at a sharp corner.
        let (min_x, max_x, min_y, max_y) = region_bounds(&region);
        assert!(cell.outline.len() > 4);
        for point in &cell.outline {
            let x = cell.center_x + point[0];
            let y = cell.center_y + point[1];
            let sharp = (x - min_x).abs() < 0.5 || (x - max_x).abs() < 0.5;
            let sharp_y = (y - min_y).abs() < 0.5 || (y - max_y).abs() < 0.5;
            assert!(!(sharp && sharp_y), "sharp corner kept at ({x}, {y})");
        }
    }

    #[test]
    fn tiny_values_keep_a_visible_minimum_area() {
        let cells = cells(&[("big", 10_000.0), ("tiny", 0.001)], 600.0, 400.0);
        let tiny = cells.iter().find(|cell| cell.id == "tiny").unwrap();
        assert!(tiny.radius > 3.0, "tiny radius = {}", tiny.radius);
        assert!(tiny.outline.len() >= 3);
    }

    #[test]
    fn many_small_items_are_not_dropped() {
        let values: Vec<(String, f64)> = (0..64)
            .map(|index| (format!("p{index}"), (index + 1) as f64))
            .collect();
        let items: Vec<CellItem> = values.iter().map(|(id, value)| item(id, *value)).collect();
        let cells = layout_cells(&items, 430.0, 220.0);
        assert_eq!(cells.len(), 64);
    }

    #[test]
    fn layout_is_deterministic() {
        let values = [("a", 1.0), ("b", 2.0), ("c", 3.0), ("d", 4.0)];
        let first = cells(&values, 500.0, 400.0);
        let second = cells(&values, 500.0, 400.0);
        assert_eq!(first, second);
    }

    #[test]
    fn changing_a_value_changes_the_cell_area_not_the_item_set() {
        let before = cells(&[("a", 2.0), ("b", 8.0)], 600.0, 400.0);
        let after = cells(&[("a", 8.0), ("b", 2.0)], 600.0, 400.0);
        let before_a = before.iter().find(|cell| cell.id == "a").unwrap();
        let after_a = after.iter().find(|cell| cell.id == "a").unwrap();
        assert!(after_a.radius > before_a.radius);
    }

    #[test]
    fn outlines_have_no_duplicate_vertices() {
        let cells = cells(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], 600.0, 400.0);
        for cell in cells {
            for index in 0..cell.outline.len() {
                let next = (index + 1) % cell.outline.len();
                let dx = cell.outline[index][0] - cell.outline[next][0];
                let dy = cell.outline[index][1] - cell.outline[next][1];
                assert!(dx * dx + dy * dy > 1e-4, "duplicate vertex in {}", cell.id);
            }
        }
    }

    #[test]
    fn outline_area_matches_the_reported_radius() {
        let cells = cells(&[("a", 1.0), ("b", 2.0), ("c", 3.0)], 600.0, 400.0);
        for cell in cells {
            let area = signed_area(&cell.outline).abs();
            let reported = cell.radius * cell.radius * PI;
            assert!((area - reported).abs() / reported < 0.01);
        }
    }
    #[test]
    fn larger_cells_are_softly_biased_toward_the_top() {
        let values: Vec<(String, f64)> = (0..18)
            .map(|index| (format!("p{index}"), ((index + 1) * (index + 1)) as f64))
            .collect();
        let items: Vec<CellItem> = values.iter().map(|(id, value)| item(id, *value)).collect();
        let mut cells = layout_cells(&items, 900.0, 600.0);
        cells.sort_by(|left, right| right.radius.total_cmp(&left.radius));
        let third = cells.len() / 3;
        let top_mean: f32 =
            cells[..third].iter().map(|cell| cell.center_y).sum::<f32>() / third as f32;
        let bottom_mean: f32 = cells[cells.len() - third..]
            .iter()
            .map(|cell| cell.center_y)
            .sum::<f32>()
            / third as f32;
        assert!(
            top_mean + 60.0 < bottom_mean,
            "top mean {top_mean}, bottom mean {bottom_mean}"
        );
        // Soft bias, not a hard row assignment: the largest and smallest
        // cells may still share a horizontal band, but sizes trend upward.
        assert!(cells.len() == 18);
    }

    fn point_segment_distance(point: Point, a: Point, b: Point) -> f32 {
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let length_squared = dx * dx + dy * dy;
        let t = if length_squared > 0.0 {
            (((point[0] - a[0]) * dx + (point[1] - a[1]) * dy) / length_squared).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let nearest = [a[0] + dx * t, a[1] + dy * t];
        ((point[0] - nearest[0]).powi(2) + (point[1] - nearest[1]).powi(2)).sqrt()
    }

    fn minimum_seam(cells: &[Cell]) -> f32 {
        let mut seam = f32::INFINITY;
        for (index, a) in cells.iter().enumerate() {
            for b in cells.iter().skip(index + 1) {
                for &offset in &a.outline {
                    let point = [a.center_x + offset[0], a.center_y + offset[1]];
                    for edge in 0..b.outline.len() {
                        let p = b.outline[edge];
                        let q = b.outline[(edge + 1) % b.outline.len()];
                        seam = seam.min(point_segment_distance(
                            point,
                            [b.center_x + p[0], b.center_y + p[1]],
                            [b.center_x + q[0], b.center_y + q[1]],
                        ));
                    }
                }
                for &offset in &b.outline {
                    let point = [b.center_x + offset[0], b.center_y + offset[1]];
                    for edge in 0..a.outline.len() {
                        let p = a.outline[edge];
                        let q = a.outline[(edge + 1) % a.outline.len()];
                        seam = seam.min(point_segment_distance(
                            point,
                            [a.center_x + p[0], a.center_y + p[1]],
                            [a.center_x + q[0], a.center_y + q[1]],
                        ));
                    }
                }
            }
        }
        seam
    }

    #[test]
    fn dense_skewed_layout_keeps_positive_seams() {
        // This set previously hit the global zero-seam fallback: many tiny
        // values plus a few large ones left sites close enough that the
        // full cell gap could not be applied, and the whole diagram lost
        // every seam at once.
        let values = [
            ("pid:74392:0", 177.545438),
            ("pid:64747:1", 0.019238852),
            ("pid:66652:2", 0.179456001),
            ("pid:62162:3", 0.964494117),
            ("pid:80109:4", 0.264725045),
            ("pid:60469:5", 0.232281295),
            ("pid:56859:6", 4.973317881),
            ("pid:15737:7", 0.077251277),
            ("pid:78752:8", 1.768655006),
            ("pid:20865:9", 282.664374113),
            ("pid:24479:10", 0.270159469),
            ("pid:40496:11", 0.166604064),
            ("pid:50978:12", 0.048890957),
            ("pid:63948:13", 0.010008968),
            ("pid:46793:14", 0.782440386),
            ("pid:26251:15", 2.957773781),
            ("pid:48617:16", 0.010247606),
            ("pid:69548:17", 0.210126874),
            ("pid:66772:18", 0.304637256),
            ("pid:6324:19", 0.010261309),
            ("pid:85984:20", 0.056215068),
            ("pid:64700:21", 0.152834157),
            ("pid:58039:22", 0.134353433),
            ("pid:29089:23", 0.303582547),
            ("pid:24374:24", 1.192337199),
            ("pid:34111:25", 0.064382454),
            ("pid:25008:26", 3.139631576),
            ("pid:59301:27", 0.421922471),
            ("pid:49551:28", 0.079116181),
            ("pid:61108:29", 1.171279994),
            ("pid:35120:30", 0.068555073),
            ("pid:63874:31", 1.492582188),
            ("pid:63315:32", 3.565467515),
        ];
        let cells = layout_cells(&items(&values), 535.288, 317.782);
        assert!(cells.len() >= 32);
        let seam = minimum_seam(&cells);
        assert!(seam > 0.1, "dense layout lost its seams: min gap {seam}");
    }

    #[test]
    fn style_dispatch_keeps_both_layouts_available() {
        let values = [("a", 3.0), ("b", 2.0), ("c", 1.0)];
        let items = items(&values);
        let default = layout_cells_with_style(&items, 700.0, 450.0, CellStyle::Default);
        assert_eq!(default, layout_cells(&items, 700.0, 450.0));
        let cells = layout_cells_with_style(&items, 700.0, 450.0, CellStyle::Cells);
        assert_eq!(cells.len(), values.len());
        for cell in &cells {
            assert!(cell.radius > 0.0);
            assert!(cell.outline.len() > 48, "legacy Chaikin outline expected");
        }
        // The default weighted layout and the packed circle pile are distinct.
        assert_ne!(default, cells);
    }
}
