//! Legacy cell style: gravity-packed circles whose shared walls are deformed
//! into an organic tissue. This is the layout the app used before the weighted
//! power-diagram ("default") style, kept intact so it remains selectable.
//!
//! `layout_cells` produces the same rounded outlines the old paint path
//! generated each frame, evaluated once at the final positions.

use std::f32::consts::TAU;

use crate::layout::Cell;
use crate::metric::CellItem;
use crate::tuning::{
    AREA_FILL_RATIO, CELL_FREE_SLACK, CELL_NEIGHBOR_RANGE, CELL_SHRINK, CELL_VERTICES,
    CONTACT_SOFTNESS, ORGANIC_BOOST, PACK_TIGHTNESS, PADDING, X_SAMPLES,
};

/// A positioned cell: `center` is in the coordinate space of the cell
/// area (origin at its top-left), `radius` in the same units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PackedCell {
    pub id: String,
    pub label: String,
    pub value: f64,
    pub center_x: f32,
    pub center_y: f32,
    pub radius: f32,
}

/// A neighbor for cell computation, position relative to the cell center.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Neighbor {
    pub dx: f32,
    pub dy: f32,
    pub radius: f32,
}

/// How much organic deformation (corner rounding, membrane
/// seam) applies at the given `PACK_TIGHTNESS`. The raw `1 - tightness`
/// is amplified by [`ORGANIC_BOOST`] so mid-high tightness still curves
/// like natural cells instead of looking like a sharp polygon, but the
/// result is clamped to 1 and collapses to exactly 0 at full tightness,
/// preserving the zero-gap tessellation there.
fn effective_organic(tightness: f32) -> f32 {
    ((1.0 - tightness) * ORGANIC_BOOST).clamp(0.0, 1.0)
}

/// Per-cell neighbors within `CELL_NEIGHBOR_RANGE` (relative to each
/// cell's center), index-aligned with `cells`. Feeds [`cell_edge`] so
/// neighboring cells share boundary walls, like cells in a tissue.
fn neighbors_of(cells: &[PackedCell]) -> Vec<Vec<Neighbor>> {
    let mut neighbors = vec![Vec::new(); cells.len()];
    for i in 0..cells.len() {
        for j in (i + 1)..cells.len() {
            let (a, b) = (&cells[i], &cells[j]);
            let dx = b.center_x - a.center_x;
            let dy = b.center_y - a.center_y;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist >= (a.radius + b.radius) * CELL_NEIGHBOR_RANGE {
                continue;
            }
            neighbors[i].push(Neighbor {
                dx,
                dy,
                radius: b.radius,
            });
            neighbors[j].push(Neighbor {
                dx: -dx,
                dy: -dy,
                radius: a.radius,
            });
        }
    }
    neighbors
}

/// Distance from the cell center to the edge of its power-diagram cell
/// along `angle` (radians). The boundary between two cells is the power
/// bisector where `|pi|² - ri² = |pj|² - rj²`; solving along direction
/// `u` gives `t = (|d|² - rj² + r²) / (2 · u·d)` for each neighbor ahead
/// (`u·d > 0`). The cell also ends at the area walls (floor, sides, top).
/// Directions with no constraint at all are capped at
/// `radius * CELL_FREE_SLACK` so open edges bulge only a little.
fn cell_edge(
    x: f32,
    y: f32,
    radius: f32,
    neighbors: &[Neighbor],
    angle: f32,
    area_w: f32,
    area_h: f32,
) -> f32 {
    let ux = angle.cos();
    let uy = angle.sin();
    let mut limit = radius * CELL_FREE_SLACK;
    for n in neighbors {
        let proj = ux * n.dx + uy * n.dy;
        if proj <= 0.0 {
            continue;
        }
        let dist_sq = n.dx * n.dx + n.dy * n.dy;
        let t = (dist_sq - n.radius * n.radius + radius * radius) / (2.0 * proj);
        if t > 0.0 && t < limit {
            limit = t;
        }
    }
    // Area walls: the cell cannot extend past the cell area bounds.
    if ux > f32::EPSILON {
        limit = limit.min((area_w - x) / ux);
    } else if ux < -f32::EPSILON {
        limit = limit.min(x / -ux);
    }
    if uy > f32::EPSILON {
        limit = limit.min((area_h - y) / uy);
    } else if uy < -f32::EPSILON {
        limit = limit.min(y / -uy);
    }
    limit.max(0.0)
}

/// Lays out cells in the given area so they fill it: the reference radius
/// is solved from `AREA_FILL_RATIO` (total circle area ≈ fill × area), so
/// the pile occupies the whole region instead of a short heap.
/// Each cell's radius stays proportional to the square root of its share
/// of the maximum value, so cell area tracks relative resource usage.
///
/// The fill estimate is retried automatically: if cells get dropped the
/// fill shrinks, if the pile stays far from the far edge it grows.
/// When radii hit the `max_radius` clamp the search stops early.
///
/// Cells are close-packed as if gravity pointed up: items are processed
/// largest-first, and each cell is dropped onto the pile at the deepest
/// reachable resting position, so it always ends up touching the top edge
/// or at least one already-placed cell. The largest cells settle along
/// the top edge and smaller ones nestle into the valleys between them.
/// (Internally the pile is packed against the bottom edge, then the result
/// is mirrored vertically.) Cells that no longer fit are dropped (smaller
/// ones may still fit afterwards).
///
/// The function is deterministic for a given input, which keeps it testable.
fn pack_cells(
    items: &[CellItem],
    width: f32,
    height: f32,
    min_radius: f32,
    max_radius: f32,
) -> Vec<PackedCell> {
    if width <= 0.0 || height <= 0.0 || items.is_empty() {
        return Vec::new();
    }

    let mut sorted: Vec<&CellItem> = items.iter().filter(|i| i.value > 0.0).collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_by(|a, b| {
        b.value
            .partial_cmp(&a.value)
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let area_w = (width - PADDING * 2.0).max(0.0);
    let area_h = (height - PADDING * 2.0).max(0.0);
    let floor = PADDING + area_h;

    let max_value = sorted[0].value;
    let shares: Vec<f32> = sorted
        .iter()
        .map(|i| (i.value / max_value).sqrt() as f32)
        .collect();
    let share_sq_sum: f32 = shares.iter().map(|s| s * s).sum();
    // Largest radius still fits the area on its own; capping the reference
    // (not each radius) keeps proportions when the fill solution exceeds
    // the max radius clamp.
    let fit_cap = area_w.min(area_h) * 0.5;
    let reference_for = |fill: f32| -> f32 {
        (fill * area_w * area_h / (std::f32::consts::PI * share_sq_sum))
            .sqrt()
            .min(fit_cap)
            .min(max_radius)
            .max(min_radius)
    };
    let radii_for = |fill: f32| -> Vec<f32> {
        let reference = reference_for(fill);
        shares
            .iter()
            .map(|s| (reference * s).clamp(min_radius, max_radius))
            .collect()
    };

    let mut fill = AREA_FILL_RATIO;
    let mut best: Vec<PackedCell> = Vec::new();
    let mut best_score = f32::NEG_INFINITY;
    let mut prev_radii: Option<Vec<f32>> = None;
    for _ in 0..8 {
        let radii = radii_for(fill);
        if prev_radii.as_ref() == Some(&radii) {
            // Clamp reached: growing/shrinking the fill no longer changes
            // the radii, so further attempts would repeat this one.
            break;
        }
        prev_radii = Some(radii.clone());

        let packed = drop_pack(&sorted, &radii, area_w, floor);
        let dropped = (sorted.len() - packed.len()) as f32;
        let top_gap = packed
            .iter()
            .map(|b| b.center_y - b.radius - PADDING)
            .fold(f32::INFINITY, f32::min);
        // Prefer zero drops above everything, then the smallest empty band
        // above the pile.
        let drop_weight = area_h * 10.0 + 1.0;
        let score = -dropped * drop_weight - top_gap;
        if score > best_score {
            best_score = score;
            best = packed;
        }
        if dropped == 0.0 && top_gap <= area_h * 0.05 {
            break;
        }
        fill *= if dropped > 0.0 { 0.85 } else { 1.15 };
    }

    // Gravity points up: mirror the bottom-packed pile so it hangs from the
    // top edge instead of resting on the floor. Distances and tangency are
    // preserved, so the packing properties hold unchanged.
    for b in &mut best {
        b.center_y = height - b.center_y;
    }

    best
}

/// Drops each cell (largest first) onto the pile at its deepest resting
/// position; cells that do not fit are skipped. The pile grows against
/// the `floor` (the largest y); the caller mirrors it afterwards.
fn drop_pack(items: &[&CellItem], radii: &[f32], area_w: f32, floor: f32) -> Vec<PackedCell> {
    let mut cells: Vec<PackedCell> = Vec::with_capacity(items.len());
    for (item, &radius) in items.iter().zip(radii) {
        let x_lo = PADDING + radius;
        let x_hi = PADDING + area_w - radius;
        if x_lo > x_hi {
            // Wider than the area; smaller cells may still fit.
            continue;
        }

        // Candidate drop positions: exact valley points where the cell
        // would touch two placed cells at once, plus a uniform sweep of
        // the width as a fallback. Each candidate is settled to its resting
        // position, and the deepest one wins.
        let mut candidates: Vec<f32> = (0..=X_SAMPLES)
            .map(|i| x_lo + (x_hi - x_lo) * i as f32 / X_SAMPLES as f32)
            .collect();
        for (i, a) in cells.iter().enumerate() {
            for b in cells.iter().skip(i + 1) {
                let reach = a.radius + b.radius + radius * 2.0;
                if (a.center_x - b.center_x).abs() > reach {
                    continue; // too far apart to share a valley
                }
                if let Some(x) = valley_x(a, b, radius) {
                    if x >= x_lo && x <= x_hi {
                        candidates.push(x);
                    }
                }
            }
        }

        let mut best_x = f32::NAN;
        let mut best_y = f32::NEG_INFINITY;
        for x in candidates {
            let y = resting_y(x, radius, &cells, floor);
            if y - radius < PADDING - 0.01 {
                // Sticks out above the top edge: no room at this position.
                continue;
            }
            if y > best_y {
                best_y = y;
                best_x = x;
            }
        }
        if best_x.is_nan() {
            // No room anywhere; smaller cells may still fit.
            continue;
        }

        cells.push(PackedCell {
            id: item.id.clone(),
            label: item.label.clone(),
            value: item.value,
            center_x: best_x,
            center_y: best_y,
            radius,
        });
    }
    cells
}

/// The `x` where a cell of `radius` dropped vertically can touch both
/// placed cells `a` and `b` at once (the valley between them). Solves the
/// two-circle tangency system and returns the upper solution.
fn valley_x(a: &PackedCell, b: &PackedCell, radius: f32) -> Option<f32> {
    let di = radius + a.radius;
    let dj = radius + b.radius;
    let (xi, yi) = (a.center_x, a.center_y);
    let (xj, yj) = (b.center_x, b.center_y);

    // Radical line of the two tangency circles: a*x + b_*y = c.
    let a_ = 2.0 * (xj - xi);
    let b_ = 2.0 * (yj - yi);
    let c = dj * dj - di * di + xi * xi - xj * xj + yi * yi - yj * yj;
    if a_.abs() < 1e-9 && b_.abs() < 1e-9 {
        return None;
    }

    if b_.abs() >= a_.abs() {
        // y = m*x + k
        let m = -a_ / b_;
        let k = c / b_;
        let qa = 1.0 + m * m;
        let qb = -2.0 * xi + 2.0 * m * (k - yi);
        let qc = xi * xi + (k - yi) * (k - yi) - di * di;
        let d = qb * qb - 4.0 * qa * qc;
        if d < 0.0 {
            return None;
        }
        let x1 = (-qb + d.sqrt()) / (2.0 * qa);
        let x2 = (-qb - d.sqrt()) / (2.0 * qa);
        Some(if m * x1 + k <= m * x2 + k { x1 } else { x2 })
    } else {
        // x = m*y + k
        let m = -b_ / a_;
        let k = c / a_;
        let qa = 1.0 + m * m;
        let qb = -2.0 * yi + 2.0 * m * (k - xi);
        let qc = yi * yi + (k - xi) * (k - xi) - di * di;
        let d = qb * qb - 4.0 * qa * qc;
        if d < 0.0 {
            return None;
        }
        let y1 = (-qb + d.sqrt()) / (2.0 * qa);
        let y2 = (-qb - d.sqrt()) / (2.0 * qa);
        let y = y2.min(y1); // the upper of the two tangent solutions
        Some(m * y + k)
    }
}

/// The lowest `y` at which a cell of `radius` centered at `x` can rest
/// without overlapping any placed cell: it touches the floor or whichever
/// placed cell bounds it from above most tightly.
fn resting_y(x: f32, radius: f32, placed: &[PackedCell], floor: f32) -> f32 {
    let mut y = floor - radius;
    for b in placed {
        let dx = x - b.center_x;
        let sum = radius + b.radius;
        if dx.abs() < sum {
            let support = b.center_y - (sum * sum - dx * dx).sqrt();
            if support < y {
                y = support;
            }
        }
    }
    y
}

/// Radius of the smallest packed cell, matching the old monitor constant.
const MIN_RADIUS: f32 = 8.0;

/// Builds the legacy packed cells and bakes their animated outline into a
/// static rounded polygon at the target positions.
pub(crate) fn layout_cells(items: &[CellItem], width: f32, height: f32) -> Vec<Cell> {
    if width <= 0.0 || height <= 0.0 {
        return Vec::new();
    }
    let packed = pack_cells(items, width, height, MIN_RADIUS, width.min(height) * 0.5);
    if packed.is_empty() {
        return Vec::new();
    }
    let neighbors = neighbors_of(&packed);
    let softness = CONTACT_SOFTNESS + (1.0 - CONTACT_SOFTNESS) * PACK_TIGHTNESS;
    let organic = effective_organic(PACK_TIGHTNESS);
    let shrink = 1.0 - (1.0 - CELL_SHRINK) * organic;
    let cut = 0.25 * organic;

    packed
        .iter()
        .zip(&neighbors)
        .map(|(cell, neighbors)| {
            let mut points: Vec<[f32; 2]> = (0..CELL_VERTICES)
                .map(|index| {
                    let angle = index as f32 / CELL_VERTICES as f32 * TAU;
                    let edge = cell_edge(
                        cell.center_x,
                        cell.center_y,
                        cell.radius,
                        neighbors,
                        angle,
                        width,
                        height,
                    );
                    let distance = (cell.radius + softness * (edge - cell.radius)) * shrink;
                    [angle.cos() * distance, angle.sin() * distance]
                })
                .collect();
            if cut > 0.0 {
                points = chaikin_smooth(points, cut);
                points = chaikin_smooth(points, cut);
            }
            Cell {
                id: cell.id.clone(),
                label: cell.label.clone(),
                value: cell.value,
                center_x: cell.center_x,
                center_y: cell.center_y,
                radius: cell.radius,
                outline: points,
            }
        })
        .collect()
}

/// One round of Chaikin corner-cutting on a closed polygon.
fn chaikin_smooth(points: Vec<[f32; 2]>, cut: f32) -> Vec<[f32; 2]> {
    let count = points.len();
    let mut output = Vec::with_capacity(count * 2);
    for index in 0..count {
        let a = points[index];
        let b = points[(index + 1) % count];
        let at = |t: f32| [a[0] * (1.0 - t) + b[0] * t, a[1] * (1.0 - t) + b[1] * t];
        output.push(at(cut));
        output.push(at(1.0 - cut));
    }
    output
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

    fn cells(values: &[(&str, f64)], width: f32, height: f32) -> Vec<Cell> {
        let items: Vec<_> = values.iter().map(|(id, value)| item(id, *value)).collect();
        layout_cells(&items, width, height)
    }

    #[test]
    fn empty_or_degenerate_input_yields_no_cells() {
        assert!(layout_cells(&[], 400.0, 300.0).is_empty());
        assert!(layout_cells(&[item("a", 1.0)], 0.0, 300.0).is_empty());
    }

    #[test]
    fn packing_is_largest_first_and_respects_circle_separation() {
        let items: Vec<_> = (1..=8)
            .map(|index| item(&format!("p{index}"), index as f64))
            .collect();
        let packed = pack_cells(&items, 2000.0, 2000.0, 10.0, 400.0);
        assert!(packed.len() >= 2);
        for pair in packed.windows(2) {
            assert!(pair[0].radius >= pair[1].radius);
        }
        for (index, a) in packed.iter().enumerate() {
            for b in packed.iter().skip(index + 1) {
                let dx = a.center_x - b.center_x;
                let dy = a.center_y - b.center_y;
                let distance = (dx * dx + dy * dy).sqrt();
                assert!(distance + 0.01 >= a.radius + b.radius);
            }
        }
    }

    #[test]
    fn baked_outlines_are_rounded_and_inside_the_area() {
        let cells = cells(&[("a", 3.0), ("b", 2.0), ("c", 1.0)], 800.0, 500.0);
        assert!(!cells.is_empty());
        for cell in &cells {
            assert!(cell.outline.len() > CELL_VERTICES);
            for [x, y] in &cell.outline {
                let x = cell.center_x + x;
                let y = cell.center_y + y;
                assert!((0.0..=800.0).contains(&x), "{x}");
                assert!((0.0..=500.0).contains(&y), "{y}");
            }
        }
    }

    #[test]
    fn larger_values_pack_into_larger_cells() {
        let cells = cells(&[("small", 30.0), ("big", 70.0)], 1000.0, 600.0);
        let big = cells.iter().find(|cell| cell.id == "big").unwrap();
        let small = cells.iter().find(|cell| cell.id == "small").unwrap();
        assert!(big.radius > small.radius);
    }
}
