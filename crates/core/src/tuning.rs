/// Space kept between the cell area's edge and the outermost cells.
pub const AREA_MARGIN: f32 = 12.0;
/// Target area floor for one cell, so tiny processes stay visible as small
/// pebbles instead of collapsing to sub-pixel slivers.
pub const MIN_CELL_AREA: f32 = 180.0;
/// Visual seam between neighboring power cells.
pub const CELL_GAP: f32 = 8.0;

/// Initial power weight (squared radius scale) as a fraction of the target
/// area. Weights are then relaxed until each cell approaches its target.
pub const WEIGHT_INITIAL_RATIO: f32 = 0.1;
/// Clamp on one multiplicative weight correction. Large changes are spread
/// over several relaxation passes so the diagram stays stable.
pub const WEIGHT_GAIN_MIN: f32 = 0.5;
pub const WEIGHT_GAIN_MAX: f32 = 2.0;
/// Weights never go all the way to zero; a terminator cell still needs a
/// finite bisector against its neighbors.
pub const WEIGHT_MIN: f32 = 1e-3;

/// Maximum weighted-centroid relaxation passes. Each pass recomputes the
/// whole diagram, moves every site toward its cell centroid, and corrects
/// the weight toward the target area.
pub const RELAX_ITERATIONS: usize = 400;
/// Stop once all cell areas are within this relative error of their target.
pub const RELAX_TOLERANCE: f32 = 0.005;
pub const RELAX_CHECK_INTERVAL: usize = 8;

/// Soft upward pull of each site toward the vertical slot derived from its
/// target area. Larger cells are sorted into higher slots, but the pull is a
/// blend with the centroid, never a hard row assignment.
pub const TOP_BIAS: f32 = 0.15;
/// The bias is reduced to this fraction in the final relaxation phase so
/// weights can settle back onto their target areas.
pub const TOP_BIAS_SETTLE_FACTOR: f32 = 0.35;
/// Fraction of the relaxation budget that uses the full top bias.
pub const TOP_BIAS_PHASE: f32 = 0.75;

/// Short edges are merged into their neighbors so every cell keeps a small
/// number of corners; otherwise a short edge caps the corner radius and
/// leaves an almost sharp vertex.
pub const CELL_MERGE_EDGE: f32 = 16.0;
pub const MIN_CELL_SIDES: usize = 4;
pub const MAX_CELL_SIDES: usize = 7;

/// Corner radius of a rounded cell: `min(max, ratio * 2 * area / perimeter)`.
/// The second term is proportional to the cell's inscribed radius, so small
/// cells stay proportionally rounded.
pub const CORNER_RADIUS_MAX: f32 = 30.0;
pub const CORNER_RADIUS_RATIO: f32 = 0.45;
/// Quadratic Bezier segments used to approximate each rounded corner.
pub const CORNER_SEGMENTS: usize = 5;

// ---------------------------------------------------------------------------
// Legacy "Cells" style (gravity-packed circle pile with organic shared walls)
// ---------------------------------------------------------------------------

/// Empty band kept around the packed circle area at the top, sides and bottom.
pub const PADDING: f32 = 2.0;
/// Horizontal probe count for finding a resting place in the pile.
pub const X_SAMPLES: usize = 96;
/// Total circle area as a fraction of the cell area when solving the radius.
pub const AREA_FILL_RATIO: f32 = 0.95;
/// Neighbor search radius in multiples of the two circle radii.
pub const CELL_NEIGHBOR_RANGE: f32 = 3.0;
/// Blend between the circle and its power-diagram cell edge.
pub const CONTACT_SOFTNESS: f32 = 0.85;
/// Cap on an unconstrained edge, in multiples of the circle radius.
pub const CELL_FREE_SLACK: f32 = 1.2;
/// Membrane inset (1.0 = no seam between adjacent cells).
pub const CELL_SHRINK: f32 = 0.98;
/// 0 = circular/organic, 1 = exact gap-free power tessellation.
pub const PACK_TIGHTNESS: f32 = 0.85;
/// Amplifies the organic deformation at mid-range tightness values.
pub const ORGANIC_BOOST: f32 = 3.0;
/// Vertices sampled around each legacy cell outline.
pub const CELL_VERTICES: usize = 48;

/// Per-frame interpolation (lerp) factor for cell positions and sizes.
pub const ANIM_FACTOR: f32 = 0.16;
/// Below this movement the cell animation is considered settled.
pub const ANIM_EPSILON: f32 = 0.3;
