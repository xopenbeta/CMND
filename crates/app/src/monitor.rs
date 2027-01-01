use std::cell::RefCell;
use std::collections::HashMap;
#[cfg(target_os = "macos")]
use std::path::Path;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cmnd_core::tuning::{ANIM_EPSILON, ANIM_FACTOR};
use cmnd_core::{
    format_bytes, format_percent, format_rate, kill_app, kill_process, layout_cells_with_style,
    Cell, CellStyle, History, MetricKind, Sampler, Snapshot, METRIC_KINDS,
};
use gpui::{
    anchored, canvas, div, fill, img, point, prelude::*, px, rgb, size, App, Bounds, ClickEvent,
    Context, FocusHandle, Font, FontWeight, Hsla, IntoElement, LineCap, LineJoin, MouseExitEvent,
    MouseMoveEvent, ParentElement, PathBuilder, PathStyle, Pixels, Point, Render, RenderImage,
    SharedString, StrokeOptions, Styled, TextAlign, TextRun, Window,
};

use crate::cards::{metric_card, metric_color, CARD_BG};
use crate::chart;
use crate::settings::{self, Action as SettingsAction, Area, Page, Preferences, FOOTER_HEIGHT};
use crate::telemetry::{self, Telemetry};
use crate::updates::{self, UpdateInfo};
use serde_json::json;

const FIRST_REFRESH_DELAY: Duration = Duration::from_millis(300);
const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const HISTORY_CAPACITY: usize = 120;
const CARDS_HEIGHT: f32 = 132.0;
const ROOT_PADDING: f32 = 12.0;
// The 4px bottom inset is folded into the footer so its text is centered in
// the full 30px visual footer without changing the overall bottom bar height.
const ROOT_BOTTOM_PADDING: f32 = 0.0;
const ROOT_GAP: f32 = 12.0;

const ROOT_BG: u32 = 0xffffff;
const ROOT_TEXT: u32 = 0x1f2328;
const MUTED_TEXT: u32 = 0x6e7681;

const LABEL_MIN_RADIUS: f32 = 26.0;

const VALUE_MIN_RADIUS: f32 = 34.0;
const LABEL_FONT_SIZE: f32 = 13.0;
const VALUE_FONT_SIZE: f32 = 12.0;
const TEXT_LINE_HEIGHT: f32 = 1.3;
const TEXT_EDGE_MARGIN: f32 = 3.0;
const TEXT_VALUE_GAP: f32 = 2.0;
const CELL_ICON_SIZE: f32 = 20.0;
const CELL_ICON_GAP: f32 = 4.0;
/// Grid icons are tiny; the focus view is the only place that needs the
/// larger raster (96pt at 2x).
const CELL_ICON_RASTER_SIZE: isize = 64;
const PROCESS_ICON_RASTER_SIZE: isize = 192;
const LABEL_MAX_LINES: usize = 4;
/// How far a hovered cell rises, plus the shadow it leaves behind.
const CELL_HOVER_LIFT: f32 = 3.0;
const CELL_HOVER_SCALE: f32 = 1.03;
const CELL_HOVER_SHADOW_OFFSET: f32 = 2.0;
const HOVER_ANIM_FACTOR: f32 = 0.2;
const HOVER_ANIM_EPSILON: f32 = 0.005;
const TOOLTIP_POINTER_OFFSET_X: f32 = 14.0;
const TOOLTIP_POINTER_OFFSET_Y: f32 = 18.0;
const TOOLTIP_SHOW_DELAY: Duration = Duration::from_millis(300);
const CELL_REFRESH_RESUME_DELAY: Duration = Duration::from_secs(1);
const UPDATE_FIRST_CHECK_DELAY: Duration = Duration::from_secs(10);
const UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
const FOCUS_ANIM_EPSILON: f32 = 0.005;
const FOCUS_DETAILS_AT: f32 = 1.0;
/// Matches `.rounded_lg()` on the four metric cards (0.5rem).
const FOCUS_CORNER_RADIUS: f32 = 8.0;
const MORPH_POINT_COUNT: usize = 192;
/// Below this usable width a text row cannot hold even a couple of glyphs,
/// so centered placement gives up and the block follows the widest part.
const MIN_USEFUL_ROW: f32 = LABEL_FONT_SIZE * 1.5;

/// Animated state of one cell, lerping toward its layout target every frame.
struct CellAnim {
    label: String,
    value: f64,
    x: f32,
    y: f32,
    r: f32,
    target_x: f32,
    target_y: f32,
    target_r: f32,
    /// Target outline relative to the cell center, drawn at `shape_radius`
    /// and scaled by the current `r / shape_radius` while animating.
    shape: Vec<(f32, f32)>,
    shape_radius: f32,
    seed: f32,
    /// Progress (0..1) of the hover lift/scale animation.
    hover: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CardChartKey {
    generation: u64,
    width_bits: u32,
    height_bits: u32,
    density_bits: u32,
}

struct CardChart {
    image: Option<Arc<RenderImage>>,
    key: Option<CardChartKey>,
    scale: f64,
}

impl Default for CardChart {
    fn default() -> Self {
        Self {
            image: None,
            key: None,
            scale: 0.0,
        }
    }
}

/// Frozen outline points and their polar angles, used for the expand/collapse morph.
type FocusShape = (Vec<(f32, f32)>, Vec<f32>);

/// A cell expanded into a process-detail view. The outline is captured at
/// click time; automatic cell refresh is paused while this is open, so the
/// same shape is used by the expand and collapse morphs.
struct FocusCell {
    id: String,
    label: String,
    /// Frozen outline of the clicked cell, in cell-area coordinates.
    target_points: Vec<(f32, f32)>,
    target_angles: Vec<f32>,
    seed: f32,
    /// Large icon rasterized for the expanded detail view only.
    icon: Option<Arc<RenderImage>>,
    /// Relative area of the clicked cell, used to pick its gray shade.
    gray_tone: f32,
    progress: f32,
    closing: bool,
    killed: bool,
    error: Option<String>,
}

/// Samples system metrics off the main thread and feeds the state entity.
pub struct MonitorState {
    metric: MetricKind,
    snapshot: Snapshot,
    has_snapshot: bool,
    cpu_history: History<f64>,
    memory_history: History<f64>,
    net_history: History<f64>,
    disk_history: History<f64>,
    card_times: History<f64>,
    chart_clock: Instant,
    chart_generation: u64,
    card_charts: [CardChart; 4],
    card_chart_pending: [Option<CardChartKey>; 4],
    cells: HashMap<String, CellAnim>,
    #[cfg(target_os = "macos")]
    process_icons: HashMap<String, ProcessIcon>,
    animating: bool,
    /// Cached target layout so per-frame animation renders skip the (heavier)
    /// relaxation; recomputed only when inputs actually change.
    layout: Vec<Cell>,
    layout_metric: MetricKind,
    layout_area: (f32, f32),
    layout_offset: f32,
    /// Per-metric usage fraction captured with the last cells refresh. The
    /// card refresh updates the displayed totals separately; using those
    /// fresher totals here would relayout cells on every card tick.
    cell_usage: [f32; 4],
    layout_style: CellStyle,
    layout_dirty: bool,
    /// Cell id under the pointer and the last pointer position (window
    /// coordinates). The tooltip is drawn at the pointer while this is set.
    hovered_cell: Option<String>,
    hover_pointer: Option<Point<Pixels>>,
    tooltip_ready: bool,
    /// Incremented whenever the hovered cell changes, so a delayed tooltip
    /// from an earlier cell cannot reveal the new one early.
    hover_generation: u64,
    focus: Option<FocusCell>,
    /// Cell refresh stays paused while a cell is expanded and for a short
    /// cooldown after it collapses.
    cell_refresh_resume_at: Option<Instant>,
    /// Bounds of the cell canvas, captured by its prepaint callback and used
    /// to turn window-space mouse coordinates into cell-space hit tests.
    cell_area_bounds: Rc<RefCell<Option<Bounds<Pixels>>>>,
    preferences: Preferences,
    preferences_path: Option<PathBuf>,
    settings_page: Option<Page>,
    about_icon: Option<Arc<RenderImage>>,
    update: Option<UpdateInfo>,
    telemetry: Option<Telemetry>,
    toolbar_focus: Option<FocusHandle>,
    dialog_focus: Option<FocusHandle>,
}

impl MonitorState {
    pub fn new(preferences_path: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut state = Self::with_history_capacity(HISTORY_CAPACITY);
        state.preferences = preferences_path
            .as_deref()
            .map(Preferences::load)
            .unwrap_or_default();
        state.preferences_path = preferences_path;
        let tracker = Telemetry::start();
        if let Some(tracker) = &tracker {
            tracker.track(telemetry::APP_OPEN, None);
        }
        state.telemetry = tracker;
        Self::start_sampling(cx);
        Self::start_update_check(cx);
        state
    }

    fn track(&self, operation: u32, extra: Option<serde_json::Value>) {
        if let Some(tracker) = &self.telemetry {
            tracker.track(operation, extra);
        }
    }

    fn start_update_check(cx: &mut Context<Self>) {
        if cfg!(test) {
            return;
        }
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            executor.timer(UPDATE_FIRST_CHECK_DELAY).await;
            loop {
                let update = cx
                    .background_spawn(async {
                        updates::check_for_update(env!("CARGO_PKG_VERSION"))
                    })
                    .await;
                if let Some(update) = update {
                    let version = update.version.clone();
                    if this
                        .update(cx, |state, cx| {
                            let changed = state
                                .update
                                .as_ref()
                                .map(|current| current.version != version)
                                .unwrap_or(true);
                            if changed {
                                state.update = Some(update);
                                state.track(
                                    telemetry::UPDATE_AVAILABLE,
                                    Some(json!({"version": version})),
                                );
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                executor.timer(UPDATE_CHECK_INTERVAL).await;
            }
        })
        .detach();
    }

    fn start_sampling(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            // Prime the sampler before waiting for the first refresh. The
            // priming refresh establishes the CPU baseline; if it ran in the
            // first tick together with that refresh, the interval would be
            // near zero and most process CPU values would be missing from the
            // initial cell layout.
            let mut sampler = Some(cx.background_spawn(async { Sampler::new() }).await);
            let mut delay = FIRST_REFRESH_DELAY;
            let mut last_cards = None;
            let mut last_cells = None;
            loop {
                executor.timer(delay).await;
                let started_at = executor.now();
                let (cells_wanted, focus_pid) = this
                    .update(cx, |state, _| state.sampling_hints(started_at, last_cells))
                    .unwrap_or((false, None));
                let owned = sampler.take();
                let (refreshed_sampler, snapshot) = cx
                    .background_spawn(async move {
                        let mut sampler = owned.expect("sampler is primed");
                        let snapshot =
                            sampler.refresh_with(SAMPLE_INTERVAL, cells_wanted, focus_pid);
                        (sampler, snapshot)
                    })
                    .await;
                sampler = Some(refreshed_sampler);

                let applied = this.update(cx, |state, cx| {
                    let cards_due = refresh_due(
                        &mut last_cards,
                        started_at,
                        state.preferences.interval(Area::Cards),
                    );
                    let cells_due = if !cells_wanted || state.cell_refresh_blocked(started_at) {
                        false
                    } else if state.cell_refresh_resume_at.is_some() {
                        state.cell_refresh_resume_at = None;
                        last_cells = Some(started_at);
                        true
                    } else {
                        refresh_due(
                            &mut last_cells,
                            started_at,
                            state.preferences.interval(Area::Cells),
                        )
                    };
                    if cards_due || cells_due {
                        state.apply_snapshot(snapshot, cards_due, cells_due);
                        #[cfg(target_os = "macos")]
                        if cells_due {
                            state.refresh_process_icons(cx);
                        }
                        cx.notify();
                    }
                });
                if applied.is_err() {
                    break;
                }
                delay = SAMPLE_INTERVAL.saturating_sub(executor.now() - started_at);
            }
        })
        .detach();
    }

    fn sampling_hints(&self, now: Instant, last_cells: Option<Instant>) -> (bool, Option<u32>) {
        let cells = if self.cell_refresh_blocked(now) {
            false
        } else if self.cell_refresh_resume_at.is_some() {
            true
        } else {
            last_cells.is_none_or(|last| now - last >= self.preferences.interval(Area::Cells))
        };
        let focus_pid = self
            .focus
            .as_ref()
            .and_then(|focus| process_pid(&focus.id))
            .map(|pid| pid as u32);
        (cells, focus_pid)
    }

    fn cell_refresh_blocked(&self, now: Instant) -> bool {
        self.focus.is_some()
            || self
                .cell_refresh_resume_at
                .is_some_and(|resume_at| now < resume_at)
    }

    fn with_history_capacity(capacity: usize) -> Self {
        MonitorState {
            metric: MetricKind::Cpu,
            snapshot: Snapshot::empty(),
            has_snapshot: false,
            cpu_history: History::new(capacity),
            memory_history: History::new(capacity),
            net_history: History::new(capacity),
            disk_history: History::new(capacity),
            card_times: History::new(capacity),
            chart_clock: Instant::now(),
            chart_generation: 0,
            card_charts: std::array::from_fn(|_| CardChart::default()),
            card_chart_pending: [None; 4],
            cells: HashMap::new(),
            #[cfg(target_os = "macos")]
            process_icons: HashMap::new(),
            animating: false,
            layout: Vec::new(),
            layout_metric: MetricKind::Cpu,
            layout_area: (0.0, 0.0),
            layout_offset: 0.0,
            cell_usage: [1.0; 4],
            layout_style: CellStyle::Default,
            layout_dirty: true,
            hovered_cell: None,
            hover_pointer: None,
            tooltip_ready: false,
            hover_generation: 0,
            focus: None,
            cell_refresh_resume_at: None,
            cell_area_bounds: Rc::new(RefCell::new(None)),
            preferences: Preferences::default(),
            preferences_path: None,
            settings_page: None,
            about_icon: None,
            update: None,
            telemetry: None,
            toolbar_focus: None,
            dialog_focus: None,
        }
    }

    fn apply_snapshot(&mut self, mut snapshot: Snapshot, refresh_cards: bool, refresh_cells: bool) {
        if refresh_cards {
            self.card_times
                .push(self.chart_clock.elapsed().as_secs_f64());
            self.cpu_history.push(snapshot.cpu_percent);
            self.memory_history
                .push(if snapshot.memory_total_bytes > 0.0 {
                    snapshot.memory_used_bytes / snapshot.memory_total_bytes * 100.0
                } else {
                    0.0
                });
            self.net_history
                .push(snapshot.net_rx_rate + snapshot.net_tx_rate);
            self.disk_history
                .push(snapshot.disk_read_rate + snapshot.disk_write_rate);
            self.chart_generation = self.chart_generation.wrapping_add(1);
            if !refresh_cells {
                std::mem::swap(&mut snapshot.items, &mut self.snapshot.items);
                // Process scans are deferred to the cell cadence. Card-only
                // snapshots therefore carry at most a refreshed focus row;
                // keep the last top-item details around so clicking a cell
                // still opens its details before the next cell refresh.
                let mut details = std::mem::take(&mut self.snapshot.processes);
                for (id, detail) in snapshot.processes.drain() {
                    details.insert(id, detail);
                }
                snapshot.processes = details;
            }
            self.snapshot = snapshot;
        } else if refresh_cells {
            self.snapshot.items = snapshot.items;
            self.snapshot.processes = snapshot.processes;
        }
        if refresh_cells {
            self.cell_usage = METRIC_KINDS.map(|kind| self.snapshot.usage_fraction(kind));
            self.has_snapshot = true;
            self.layout_dirty = true;
        }
    }

    fn settings_action(
        &mut self,
        action: SettingsAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            SettingsAction::Open => {
                self.track(telemetry::OPEN_SETTINGS, None);
                if self.hovered_cell.take().is_some() {
                    self.hover_pointer = None;
                    self.tooltip_ready = false;
                    self.hover_generation = self.hover_generation.wrapping_add(1);
                    self.animating = true;
                }
                self.settings_page = Some(Page::Basic);
                if self.about_icon.is_none() {
                    self.about_icon = gpui::Image::from_bytes(
                        gpui::ImageFormat::Png,
                        crate::APP_ICON_PNG.to_vec(),
                    )
                    .to_image_data(cx.svg_renderer())
                    .ok();
                }
                let focus = self.dialog_focus.get_or_insert_with(|| cx.focus_handle());
                focus.focus(window, cx);
            }
            SettingsAction::Close => {
                self.settings_page = None;
                if let Some(focus) = &self.toolbar_focus {
                    focus.focus(window, cx);
                }
            }
            SettingsAction::Show(page) => self.settings_page = Some(page),
            SettingsAction::Set(area, seconds) => {
                if !self.preferences.set(area, seconds) {
                    return;
                }
                let area = match area {
                    Area::Cells => "cells",
                    Area::Cards => "cards",
                };
                self.track(
                    telemetry::SET_INTERVAL,
                    Some(json!({"area": area, "seconds": seconds})),
                );
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::SetStyle(style) => {
                if !self.preferences.set_style(style) {
                    return;
                }
                let style = match style {
                    CellStyle::Default => "default",
                    CellStyle::Cells => "cells",
                };
                self.track(telemetry::SET_STYLE, Some(json!({"style": style})));
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::SetGrayCells(gray) => {
                if !self.preferences.set_gray_cells(gray) {
                    return;
                }
                self.track(telemetry::SET_GRAY_CELLS, Some(json!({"enabled": gray})));
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::SetScaleToUsage(scale) => {
                if !self.preferences.set_scale_to_usage(scale) {
                    return;
                }
                self.track(
                    telemetry::SET_SCALE_TO_USAGE,
                    Some(json!({"enabled": scale})),
                );
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::SetGrayBackground(enabled) => {
                if !self.preferences.set_gray_background(enabled) {
                    return;
                }
                self.track(
                    telemetry::SET_GRAY_BACKGROUND,
                    Some(json!({"enabled": enabled})),
                );
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::SetKillEntireApp(enabled) => {
                if !self.preferences.set_kill_entire_app(enabled) {
                    return;
                }
                self.track(
                    telemetry::SET_KILL_ENTIRE_APP,
                    Some(json!({"enabled": enabled})),
                );
                if let Some(path) = &self.preferences_path {
                    if let Err(error) = self.preferences.save(path) {
                        log::warn!("Could not save CMND settings: {error}");
                    }
                }
            }
            SettingsAction::Feedback => {
                self.track(telemetry::FEEDBACK, None);
                cx.open_url(settings::FEEDBACK_URL);
            }
            SettingsAction::OpenUpdate => {
                if let Some(update) = self.update.clone() {
                    self.track(
                        telemetry::UPDATE_CLICK,
                        Some(json!({"version": update.version})),
                    );
                    cx.open_url(&update.url);
                }
            }
        }
        cx.notify();
    }

    fn chart_points_for(&self, kind: MetricKind) -> Vec<(f64, f64)> {
        self.history_for(kind)
            .iter()
            .copied()
            .zip(self.card_times.iter())
            .map(|(value, time)| (time, value))
            .collect()
    }

    fn refresh_card_charts(&mut self, window: &Window, cx: &mut Context<Self>) {
        let card_width =
            (window.viewport_size().width.as_f32() - 2.0 * ROOT_PADDING - 3.0 * ROOT_GAP) / 4.0;
        if card_width <= 1.0 {
            return;
        }
        let density = window.scale_factor().max(2.0);
        let key = |generation| CardChartKey {
            generation,
            width_bits: card_width.to_bits(),
            height_bits: CARDS_HEIGHT.to_bits(),
            density_bits: density.to_bits(),
        };
        for kind in METRIC_KINDS {
            let index = kind.index();
            let tick = key(self.chart_generation);
            if self.card_charts[index].key == Some(tick)
                || self.card_chart_pending[index] == Some(tick)
            {
                continue;
            }
            let points = self.chart_points_for(kind);
            if points.is_empty() {
                self.card_charts[index].image = None;
                self.card_charts[index].key = Some(tick);
                continue;
            }
            let max = points
                .iter()
                .map(|&(_, value)| value)
                .fold(0.0_f64, f64::max);
            let cap = matches!(kind, MetricKind::Cpu | MetricKind::Memory).then_some(100.0);
            let scale = chart::stable_ceiling(self.card_charts[index].scale, max, cap);
            let color = metric_color(kind);
            self.card_chart_pending[index] = Some(tick);
            cx.spawn(async move |this, cx| {
                let image = cx
                    .background_spawn(async move {
                        chart::render_chart_image(
                            &points,
                            color,
                            card_width,
                            CARDS_HEIGHT,
                            density,
                            scale,
                        )
                    })
                    .await;
                this.update(cx, |state, cx| {
                    if state.card_chart_pending[index] != Some(tick) {
                        return;
                    }
                    state.card_chart_pending[index] = None;
                    let chart = &mut state.card_charts[index];
                    chart.image = image;
                    chart.key = Some(tick);
                    chart.scale = scale;
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn history_for(&self, kind: MetricKind) -> &[f64] {
        match kind {
            MetricKind::Cpu => self.cpu_history.as_slice(),
            MetricKind::Memory => self.memory_history.as_slice(),
            MetricKind::Network => self.net_history.as_slice(),
            MetricKind::Disk => self.disk_history.as_slice(),
        }
    }

    fn cell_area_size(&self, window: &Window, top_padding: f32) -> (f32, f32) {
        let viewport = window.viewport_size();
        let height = viewport.height.as_f32()
            - CARDS_HEIGHT
            - FOOTER_HEIGHT
            - top_padding
            - ROOT_BOTTOM_PADDING
            - ROOT_GAP * 2.0;
        (
            (viewport.width.as_f32() - ROOT_PADDING * 2.0).max(0.0),
            height.max(0.0),
        )
    }

    /// Points the animation targets at the fresh layout; new cells grow in
    /// from nothing and dropped cells shrink out where they stood.
    fn sync_targets(&mut self, layout: &[Cell]) {
        let mut seen: HashMap<&str, ()> = HashMap::new();
        for cell in layout {
            seen.insert(cell.id.as_str(), ());
            let shape = cell
                .outline
                .iter()
                .map(|&[x, y]| (x, y))
                .collect::<Vec<_>>();
            if let Some(anim) = self.cells.get_mut(&cell.id) {
                anim.label = cell.label.clone();
                anim.value = cell.value;
                anim.target_x = cell.center_x;
                anim.target_y = cell.center_y;
                anim.target_r = cell.radius;
                anim.shape = shape;
                anim.shape_radius = cell.radius;
            } else {
                self.cells.insert(
                    cell.id.clone(),
                    CellAnim {
                        label: cell.label.clone(),
                        value: cell.value,
                        x: cell.center_x,
                        y: cell.center_y,
                        r: 0.01,
                        target_x: cell.center_x,
                        target_y: cell.center_y,
                        target_r: cell.radius,
                        shape,
                        shape_radius: cell.radius,
                        seed: cell_seed(&cell.id),
                        hover: 0.0,
                    },
                );
            }
        }

        for (id, anim) in self.cells.iter_mut() {
            if seen.contains_key(id.as_str()) {
                continue;
            }
            // Off-screen: shrink in place, then drop once invisible.
            anim.target_r = 0.0;
            anim.target_x = anim.x;
            anim.target_y = anim.y;
            if anim.r < 0.5 {
                anim.r = 0.0;
            }
        }
        self.cells
            .retain(|_, anim| !(anim.target_r == 0.0 && anim.r <= 0.01));
        if self
            .hovered_cell
            .as_deref()
            .is_some_and(|id| !self.cells.contains_key(id))
        {
            self.hovered_cell = None;
            self.hover_pointer = None;
            self.tooltip_ready = false;
            self.hover_generation = self.hover_generation.wrapping_add(1);
        }

        let hovered = self.hovered_cell.as_deref();
        self.animating = self.cells.iter().any(|(id, anim)| {
            let hover_target = if hovered == Some(id.as_str()) {
                1.0
            } else {
                0.0
            };
            (anim.x - anim.target_x).abs() > ANIM_EPSILON
                || (anim.y - anim.target_y).abs() > ANIM_EPSILON
                || (anim.r - anim.target_r).abs() > ANIM_EPSILON
                || (hover_target - anim.hover).abs() > HOVER_ANIM_EPSILON
        }) || self.focus.as_ref().is_some_and(|focus| {
            let target = if focus.closing { 0.0 } else { 1.0 };
            (target - focus.progress).abs() > FOCUS_ANIM_EPSILON
        });
    }

    /// Hit-test the pointer against the current animated cell outlines.
    /// Coordinates are converted from window space to the usage-scaled strip,
    /// then tested against each cell's rounded shape.
    fn cell_at(&self, pointer: Point<Pixels>) -> Option<String> {
        let bounds = self.cell_area_bounds.borrow().as_ref().copied()?;
        let strip_y = (pointer.y - bounds.origin.y).as_f32() - self.layout_offset;
        let area_x = (pointer.x - bounds.origin.x).as_f32();
        self.cells.iter().find_map(|(id, anim)| {
            if anim.r < 0.5 || anim.shape_radius <= 0.0 {
                return None;
            }
            let scale = anim.r / anim.shape_radius;
            let local_x = (area_x - anim.x) / scale;
            let local_y = (strip_y - anim.y) / scale;
            point_in_polygon(local_x, local_y, &anim.shape).then(|| id.clone())
        })
    }

    fn update_hover(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if self.focus.is_some() {
            return;
        }
        let hit = self.cell_at(pointer);
        let pointer = hit.as_ref().map(|_| pointer);
        let hover_changed = self.hovered_cell != hit;
        let changed = hover_changed || self.hover_pointer != pointer;
        if changed {
            if hover_changed {
                self.hover_generation = self.hover_generation.wrapping_add(1);
                self.tooltip_ready = false;
                if let Some(id) = &hit {
                    self.schedule_tooltip(id.clone(), cx);
                }
                self.animating = true;
            }
            self.hovered_cell = hit;
            self.hover_pointer = pointer;
            cx.notify();
        }
    }

    fn schedule_tooltip(&self, id: String, cx: &mut Context<Self>) {
        let generation = self.hover_generation;
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            executor.timer(TOOLTIP_SHOW_DELAY).await;
            let _ = this.update(cx, |state, cx| {
                if state.hover_generation == generation
                    && state.hovered_cell.as_deref() == Some(id.as_str())
                {
                    state.tooltip_ready = true;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_hover(&mut self, cx: &mut Context<Self>) {
        if self.hovered_cell.is_some() || self.hover_pointer.is_some() {
            self.hovered_cell = None;
            self.hover_pointer = None;
            self.tooltip_ready = false;
            self.hover_generation = self.hover_generation.wrapping_add(1);
            self.animating = true;
            cx.notify();
        }
    }

    fn focus_target(&self, id: &str) -> Option<FocusShape> {
        let anim = self.cells.get(id)?;
        if anim.shape.is_empty() || anim.shape_radius <= 0.0 {
            return None;
        }
        let scale = anim.r / anim.shape_radius;
        let center_x = anim.x;
        let center_y = anim.y + self.layout_offset;
        let outline: Vec<(f32, f32)> = anim
            .shape
            .iter()
            .map(|&(x, y)| (center_x + x * scale, center_y + y * scale))
            .collect();
        let points = subdivide_outline(&outline, MORPH_POINT_COUNT);
        let angles = points
            .iter()
            .map(|&(x, y)| (y - center_y).atan2(x - center_x))
            .collect();
        Some((points, angles))
    }

    fn gray_tone(&self, id: &str) -> f32 {
        let max_radius = self
            .cells
            .values()
            .map(|anim| anim.target_r)
            .fold(0.0_f32, f32::max);
        if max_radius <= 0.0 {
            return 1.0;
        }
        self.cells
            .get(id)
            .map(|anim| (anim.target_r / max_radius).powi(2).clamp(0.0, 1.0))
            .unwrap_or(1.0)
    }

    fn focus_cell_at(&mut self, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        if self.focus.is_some() {
            return;
        }
        let Some(id) = self.cell_at(pointer) else {
            return;
        };
        if process_pid(&id).is_none() {
            return;
        }
        if let Some(anim) = self.cells.get_mut(&id) {
            // Freeze the clicked cell so the collapse target cannot drift
            // while automatic cell refresh is paused.
            anim.target_x = anim.x;
            anim.target_y = anim.y;
            anim.target_r = anim.r;
        }
        let Some(anim) = self.cells.get(&id) else {
            return;
        };
        let label = anim.label.clone();
        let seed = anim.seed;
        let Some((target_points, target_angles)) = self.focus_target(&id) else {
            return;
        };
        let gray_tone = self.gray_tone(&id);
        #[cfg(target_os = "macos")]
        let focus_icon =
            process_pid(&id).and_then(|pid| load_process_icon(pid, cx, PROCESS_ICON_RASTER_SIZE));
        #[cfg(not(target_os = "macos"))]
        let focus_icon = None;
        self.focus = Some(FocusCell {
            id: id.clone(),
            label,
            target_points,
            target_angles,
            seed,
            icon: focus_icon,
            gray_tone,
            progress: 0.0,
            closing: false,
            killed: false,
            error: None,
        });
        self.cell_refresh_resume_at = None;
        self.track(
            telemetry::OPEN_PROCESS,
            Some(json!({"metric": self.metric.title().to_ascii_lowercase()})),
        );
        self.hovered_cell = None;
        self.hover_pointer = None;
        self.tooltip_ready = false;
        self.hover_generation = self.hover_generation.wrapping_add(1);
        self.animating = true;
        cx.notify();
    }

    fn close_focus(&mut self, cx: &mut Context<Self>) {
        let Some(focus) = self.focus.as_ref() else {
            return;
        };
        if focus.closing {
            return;
        }
        if let Some(focus) = self.focus.as_mut() {
            focus.closing = true;
        }
        self.animating = true;
        cx.notify();
    }

    fn kill_focus(&mut self, cx: &mut Context<Self>) {
        let Some(focus) = self.focus.as_ref() else {
            return;
        };
        if focus.closing {
            return;
        }
        let id = focus.id.clone();
        let Some(pid) = process_pid(&id) else {
            if let Some(focus) = self.focus.as_mut() {
                focus.error = Some("This cell is not a process.".to_string());
            }
            cx.notify();
            return;
        };
        if pid as u32 == std::process::id() {
            if let Some(focus) = self.focus.as_mut() {
                focus.error = Some("CMND cannot end its own process.".to_string());
            }
            cx.notify();
            return;
        }
        let entire_app = self.preferences.kill_entire_app();
        let result = if entire_app {
            kill_app(pid as u32)
        } else {
            kill_process(pid as u32)
        };
        match result {
            Ok(()) => {
                if let Some(focus) = self.focus.as_mut() {
                    focus.error = None;
                    focus.killed = true;
                    focus.closing = true;
                }
                self.track(
                    telemetry::END_PROCESS,
                    Some(json!({"ok": true, "entire_app": entire_app})),
                );
                self.animating = true;
            }
            Err(error) => {
                if let Some(focus) = self.focus.as_mut() {
                    focus.error = Some(error);
                }
            }
        }
        cx.notify();
    }

    fn render_focus_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let focus = self.focus.as_ref()?;
        if focus.closing || focus.progress < FOCUS_DETAILS_AT {
            return None;
        }
        let gray = self.preferences.gray_cells();
        let foreground = cell_foreground(gray);
        let secondary = cell_secondary(gray);
        let divider = cell_divider(gray);
        let icon_plate = if gray {
            rgb(0x000000).opacity(0.05)
        } else {
            rgb(0xffffff).opacity(0.18)
        };
        let icon_border = if gray {
            rgb(0x000000).opacity(0.14)
        } else {
            rgb(0xffffff).opacity(0.32)
        };
        let pid = process_pid(&focus.id);
        let details = self.snapshot.process(&focus.id);
        let name = details
            .map(|details| details.name.clone())
            .unwrap_or_else(|| focus.label.clone());
        let user = details
            .and_then(|details| details.user.clone())
            .unwrap_or_else(|| "Unavailable".to_string());
        let status = details
            .map(|details| details.status.clone())
            .unwrap_or_else(|| "Unavailable".to_string());
        let parent = match (
            details.and_then(|details| details.parent_pid),
            details.and_then(|details| details.parent_name.as_deref()),
        ) {
            (Some(pid), Some(name)) => format!("{name} ({pid})"),
            (Some(pid), None) => pid.to_string(),
            _ => "Unavailable".to_string(),
        };
        let executable = details
            .and_then(|details| details.executable.clone())
            .unwrap_or_else(|| "Unavailable".to_string());
        let working_directory = details
            .and_then(|details| details.working_directory.clone())
            .unwrap_or_else(|| "Unavailable".to_string());
        let command = details
            .map(|details| details.command.clone())
            .filter(|command| !command.is_empty())
            .unwrap_or_else(|| "Unavailable".to_string());
        let cpu = details
            .map(|details| format_percent(details.cpu_percent as f64))
            .unwrap_or_else(|| "Unavailable".to_string());
        let cpu_time = details
            .map(|details| format_duration(details.cpu_time_ms / 1000))
            .unwrap_or_else(|| "Unavailable".to_string());
        let memory = details
            .map(|details| format_bytes(details.memory_bytes as f64))
            .unwrap_or_else(|| "Unavailable".to_string());
        let virtual_memory = details
            .map(|details| format_bytes(details.virtual_memory_bytes as f64))
            .unwrap_or_else(|| "Unavailable".to_string());
        let uptime = details
            .map(|details| format_duration(details.run_time))
            .unwrap_or_else(|| "Unavailable".to_string());
        let disk_read = details
            .map(|details| format_rate(details.disk_read_rate))
            .unwrap_or_else(|| "Unavailable".to_string());
        let disk_write = details
            .map(|details| format_rate(details.disk_write_rate))
            .unwrap_or_else(|| "Unavailable".to_string());
        let total_read = details
            .map(|details| format_bytes(details.disk_total_read_bytes as f64))
            .unwrap_or_else(|| "Unavailable".to_string());
        let total_written = details
            .map(|details| format_bytes(details.disk_total_written_bytes as f64))
            .unwrap_or_else(|| "Unavailable".to_string());
        let disk_io = details
            .map(|details| format_rate(details.disk_read_rate + details.disk_write_rate))
            .unwrap_or_else(|| "Unavailable".to_string());
        let tasks = details
            .and_then(|details| details.tasks)
            .map(|tasks| tasks.to_string())
            .unwrap_or_else(|| "Unavailable".to_string());
        let pid_text = pid
            .map(|pid| pid.to_string())
            .unwrap_or_else(|| "Unavailable".to_string());
        let self_process = pid.is_some_and(|pid| pid as u32 == std::process::id());
        let error = focus.error.clone();
        let icon = focus.icon.clone();
        let has_icon = icon.is_some();
        let initial = name
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .collect::<String>();
        let back = cx.listener(|this, _: &ClickEvent, _, cx| this.close_focus(cx));
        let kill = cx.listener(|this, _: &ClickEvent, _, cx| this.kill_focus(cx));

        let back_button = div()
            .id("focus-back")
            .debug_selector(|| "focus-back".into())
            .cursor_pointer()
            .absolute()
            .top(px(14.))
            .left(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .size(px(36.))
            .rounded_lg()
            .hover(|style| style.opacity(0.75))
            .on_click(back)
            .child(back_chevron(foreground));
        let kill_button = div()
            .id("focus-kill")
            .debug_selector(|| "focus-kill".into())
            .px(px(14.))
            .py(px(8.))
            .rounded_md()
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(rgb(0xffffff))
            .when(self_process, |button| {
                button.bg(rgb(0x000000).opacity(0.30))
            })
            .when(!self_process, |button| {
                button
                    .bg(rgb(0xdc2626))
                    .hover(|style| style.bg(rgb(0xb91c1c)))
            })
            .cursor_pointer()
            .on_click(kill)
            .child(if self.preferences.kill_entire_app() {
                "End App"
            } else {
                "End Process"
            });
        let icon_view = div()
            .size(px(96.))
            .flex()
            .items_center()
            .justify_center()
            .when_some(icon, |view, icon| {
                view.child(img(icon).size(px(96.)).rounded(px(22.)))
            })
            .when(!has_icon, |view| {
                view.child(
                    div()
                        .size(px(96.))
                        .rounded(px(22.))
                        .bg(icon_plate)
                        .border_1()
                        .border_color(icon_border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(42.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(foreground)
                        .child(initial),
                )
            });

        let left = div()
            .w(px(210.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .items_center()
            .gap_4()
            .child(icon_view)
            .child(
                div()
                    .w_full()
                    .text_align(TextAlign::Center)
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(foreground)
                    .line_clamp(2)
                    .child(name),
            )
            .child(kill_button);
        let right = div()
            .id("focus-details")
            .debug_selector(|| "focus-details".into())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_4()
            .when_some(error, |column, error| {
                column.child(
                    div()
                        .debug_selector(|| "focus-error".into())
                        .rounded_md()
                        .bg(rgb(0x7f1d1d).opacity(0.72))
                        .p(px(10.))
                        .text_size(px(12.))
                        .text_color(rgb(0xffffff))
                        .child(error),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(28.))
                    .child(focus_stat("CPU", cpu, gray))
                    .child(focus_stat("Memory", memory, gray))
                    .child(focus_stat("Disk I/O", disk_io, gray))
                    .child(focus_stat("Uptime", uptime, gray)),
            )
            .child(div().h(px(1.)).bg(divider))
            .child(
                div().flex().gap_6().items_start().children([
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap_2()
                        .child(focus_detail_row("PID", pid_text, gray))
                        .child(focus_detail_row("Parent", parent, gray))
                        .child(focus_detail_row("User", user, gray))
                        .child(focus_detail_row("Status", status, gray))
                        .child(focus_detail_row("CPU Time", cpu_time, gray))
                        .child(focus_detail_row("Executable", executable, gray))
                        .child(focus_detail_row("Working Dir", working_directory, gray)),
                    div()
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .flex_col()
                        .gap_2()
                        .child(focus_detail_row("Virtual Memory", virtual_memory, gray))
                        .child(focus_detail_row("Disk Read", disk_read, gray))
                        .child(focus_detail_row("Disk Write", disk_write, gray))
                        .child(focus_detail_row("Total Read", total_read, gray))
                        .child(focus_detail_row("Total Written", total_written, gray))
                        .child(focus_detail_row("Tasks", tasks, gray)),
                ]),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(secondary)
                            .child("Command"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(foreground)
                            .child(command),
                    ),
            );

        Some(
            div()
                .debug_selector(|| "focus-panel".into())
                .absolute()
                .inset_0()
                .child(back_button)
                .child(
                    div()
                        .size_full()
                        .pt(px(62.))
                        .px(px(28.))
                        .pb(px(28.))
                        .flex()
                        .gap(px(32.))
                        .child(left)
                        .child(right),
                ),
        )
    }

    fn cell_tooltip_lines(&self, id: &str, cell: &CellAnim) -> Vec<String> {
        let mut lines = Vec::new();
        if let Some(pid) = process_pid(id) {
            lines.push(format!("PID {pid}"));
            for kind in [MetricKind::Cpu, MetricKind::Memory, MetricKind::Disk] {
                let value = if kind == self.metric {
                    Some(cell.value)
                } else {
                    self.snapshot
                        .items_for(kind)
                        .iter()
                        .find(|item| item.id == id)
                        .map(|item| item.value)
                };
                if let Some(value) = value {
                    lines.push(format_metric_reading(kind, value));
                }
            }
        } else {
            lines.push("Network interface".to_string());
            lines.push(format_metric_reading(self.metric, cell.value));
        }
        lines
    }

    fn render_cell_tooltip(&self) -> Option<impl IntoElement> {
        if self.settings_page.is_some() || self.focus.is_some() || !self.tooltip_ready {
            return None;
        }
        let id = self.hovered_cell.as_deref()?;
        let pointer = self.hover_pointer?;
        let cell = self.cells.get(id)?;
        if cell.r < 0.5 {
            return None;
        }
        let lines = self.cell_tooltip_lines(id, cell);
        Some(
            anchored()
                .position(point(
                    px(pointer.x.as_f32() + TOOLTIP_POINTER_OFFSET_X),
                    px(pointer.y.as_f32() + TOOLTIP_POINTER_OFFSET_Y),
                ))
                .snap_to_window()
                .child(
                    div()
                        .debug_selector(|| "cell-tooltip".into())
                        .w(px(240.))
                        .p(px(10.))
                        .rounded_md()
                        .bg(rgb(0xffffff))
                        .border_1()
                        .border_color(rgb(0xe4e7ec))
                        .shadow_lg()
                        .text_color(rgb(0x1f2328))
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(cell.label.clone()),
                        )
                        .children(lines.into_iter().map(|line| {
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(0x606974))
                                .truncate()
                                .child(line)
                        })),
                ),
        )
    }

    fn step_animation(&mut self) {
        let mut moving = false;
        let hovered = self.hovered_cell.clone();
        for (id, anim) in self.cells.iter_mut() {
            anim.x += (anim.target_x - anim.x) * ANIM_FACTOR;
            anim.y += (anim.target_y - anim.y) * ANIM_FACTOR;
            anim.r += (anim.target_r - anim.r) * ANIM_FACTOR;
            let hover_target = if hovered.as_deref() == Some(id.as_str()) {
                1.0
            } else {
                0.0
            };
            anim.hover += (hover_target - anim.hover) * HOVER_ANIM_FACTOR;
            if (anim.hover - hover_target).abs() <= HOVER_ANIM_EPSILON {
                anim.hover = hover_target;
            } else {
                moving = true;
            }
            if (anim.x - anim.target_x).abs() > ANIM_EPSILON
                || (anim.y - anim.target_y).abs() > ANIM_EPSILON
                || (anim.r - anim.target_r).abs() > ANIM_EPSILON
            {
                moving = true;
            }
        }
        let mut clear_focus = false;
        if let Some(focus) = self.focus.as_mut() {
            let target = if focus.closing { 0.0 } else { 1.0 };
            focus.progress += (target - focus.progress) * ANIM_FACTOR;
            if (focus.progress - target).abs() <= FOCUS_ANIM_EPSILON {
                focus.progress = target;
                if focus.closing {
                    clear_focus = true;
                }
            } else {
                moving = true;
            }
        }
        if clear_focus {
            if let Some(focus) = self.focus.take() {
                if focus.killed {
                    for kind in METRIC_KINDS {
                        self.snapshot.items[kind.index()].retain(|item| item.id != focus.id);
                    }
                    self.snapshot.processes.remove(&focus.id);
                    self.cells.remove(&focus.id);
                    #[cfg(target_os = "macos")]
                    self.process_icons.remove(&focus.id);
                    self.layout_dirty = true;
                }
                self.cell_refresh_resume_at = Some(Instant::now() + CELL_REFRESH_RESUME_DELAY);
            }
        }
        self.animating = moving;
    }
}

impl Render for MonitorState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.refresh_card_charts(window, cx);
        let top_padding = ROOT_PADDING;
        let full_area = self.cell_area_size(window, top_padding);
        let usage = if self.preferences.scale_to_usage() && self.has_snapshot {
            self.cell_usage[self.metric.index()]
        } else {
            1.0
        };
        let (area, layout_offset) = occupied_cell_area(full_area, usage);
        self.layout_offset = layout_offset;

        // Lay out only when the inputs changed; per-frame animation renders
        // reuse the cached target layout.
        let style = self.preferences.cell_style();
        if self.layout_dirty
            || self.layout_metric != self.metric
            || self.layout_area != area
            || self.layout_style != style
        {
            self.layout = if self.has_snapshot {
                layout_cells_with_style(self.snapshot.items_for(self.metric), area.0, area.1, style)
            } else {
                Vec::new()
            };
            self.layout_metric = self.metric;
            self.layout_area = area;
            self.layout_style = style;
            self.layout_dirty = false;
            let layout = std::mem::take(&mut self.layout);
            self.sync_targets(&layout);
            self.layout = layout;
        }

        if self.animating {
            let entity = cx.entity();
            window.on_next_frame(move |_window, cx: &mut App| {
                let _ = entity.update(cx, |state, cx| {
                    state.step_animation();
                    cx.notify();
                });
            });
        }

        let toolbar_focus = self
            .toolbar_focus
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
        let dispatch = cx.listener(|this: &mut Self, action: &SettingsAction, window, cx| {
            this.settings_action(*action, window, cx);
        });
        let tooltip = self.render_cell_tooltip();
        div()
            .id("root")
            .relative()
            .size_full()
            .bg(rgb(ROOT_BG))
            .flex()
            .flex_col()
            .p(px(ROOT_PADDING))
            .pt(px(top_padding))
            .pb(px(ROOT_BOTTOM_PADDING))
            .gap(px(ROOT_GAP))
            .text_color(rgb(ROOT_TEXT))
            .child(self.render_cell_area(cx))
            .child(
                div()
                    .h(px(CARDS_HEIGHT))
                    .flex_shrink_0()
                    .flex()
                    .gap(px(ROOT_GAP))
                    .children(METRIC_KINDS.iter().map(|&kind| {
                        metric_card(
                            kind,
                            kind == self.metric,
                            &self.snapshot,
                            self.card_charts[kind.index()].image.as_ref(),
                            cx.listener(move |this: &mut Self, _, _, cx| {
                                if this.metric != kind {
                                    this.metric = kind;
                                    this.track(
                                        telemetry::SWITCH_METRIC,
                                        Some(json!({"metric": kind.title().to_ascii_lowercase()})),
                                    );
                                }
                                cx.notify();
                            }),
                        )
                    })),
            )
            .child(settings::footer(
                &toolbar_focus,
                self.update.as_ref(),
                move |action, window, cx| dispatch(&action, window, cx),
            ))
            .when_some(tooltip, |root, tooltip| root.child(tooltip))
            .when_some(
                self.settings_page.zip(self.dialog_focus.as_ref()),
                |root, (page, focus)| {
                    let dispatch =
                        cx.listener(|this: &mut Self, action: &SettingsAction, window, cx| {
                            this.settings_action(*action, window, cx);
                        });
                    root.child(settings::dialog(
                        page,
                        self.preferences,
                        self.about_icon.as_ref(),
                        focus,
                        move |action, window, cx| {
                            dispatch(&action, window, cx);
                        },
                    ))
                },
            )
    }
}

fn refresh_due(last: &mut Option<Instant>, now: Instant, interval: Duration) -> bool {
    if last.is_some_and(|last| now - last < interval) {
        return false;
    }
    *last = Some(now);
    true
}

fn process_pid(id: &str) -> Option<i32> {
    id.strip_prefix("pid:")?.parse().ok().filter(|pid| *pid > 0)
}

#[cfg(target_os = "macos")]
struct ProcessIcon {
    label: String,
    image: Option<Arc<RenderImage>>,
    refresh_at: Instant,
}

#[cfg(target_os = "macos")]
fn process_executable(pid: i32) -> Option<PathBuf> {
    use std::{
        ffi::{CStr, OsStr},
        os::unix::ffi::OsStrExt,
    };

    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // The fixed buffer is writable for the full length passed to Darwin.
    let len = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    if len <= 0 {
        return None;
    }
    let path = Path::new(OsStr::from_bytes(
        CStr::from_bytes_until_nul(&path).ok()?.to_bytes(),
    ));
    path.is_absolute()
        .then(|| path.canonicalize().ok())
        .flatten()
}

#[cfg(target_os = "macos")]
fn app_bundles(executable: &Path) -> impl Iterator<Item = &Path> {
    executable.ancestors().skip(1).filter(|path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    })
}

#[cfg(target_os = "macos")]
fn embedded_app_owner(executable: &Path) -> Option<&Path> {
    let mut bundles = app_bundles(executable);
    let nearest = bundles.next()?;
    let (owner, embedded) = if executable.starts_with(nearest.join("Contents/MacOS")) {
        (bundles.next()?, nearest)
    } else {
        (nearest, executable)
    };
    let relative = embedded.strip_prefix(owner).ok()?;
    // Only standard embedded-code directories imply ownership; Resources can contain unrelated apps.
    [
        "Contents/Frameworks",
        "Contents/Helpers",
        "Contents/XPCServices",
        "Contents/Library/LoginItems",
    ]
    .into_iter()
    .any(|directory| relative.starts_with(directory) && relative != Path::new(directory))
    .then_some(owner)
}

#[cfg(target_os = "macos")]
fn bundled_app_icon(
    path: &Path,
    executable: Option<&Path>,
) -> Option<objc2::rc::Retained<objc2_app_kit::NSImage>> {
    use objc2_app_kit::NSWorkspace;
    use objc2_foundation::{NSBundle, NSString};

    let bundle_path = NSString::from_str(path.to_str()?);
    let bundle = NSBundle::bundleWithPath(&bundle_path)?;
    let package_type =
        bundle.objectForInfoDictionaryKey(&NSString::from_str("CFBundlePackageType"))?;
    let package_type = package_type.downcast::<NSString>().ok()?;
    if package_type.to_string() != "APPL" {
        return None;
    }
    let main = PathBuf::from(bundle.executablePath()?.to_string())
        .canonicalize()
        .ok()?;
    if !main.starts_with(path.join("Contents/MacOS"))
        || !main.is_file()
        || executable.is_some_and(|executable| executable != main)
    {
        return None;
    }
    // NSWorkspace also returns a generic icon for apps without icon metadata.
    ["CFBundleIconFile", "CFBundleIconName", "CFBundleIcons"]
        .into_iter()
        .any(|key| {
            bundle
                .objectForInfoDictionaryKey(&NSString::from_str(key))
                .is_some()
        })
        .then(|| NSWorkspace::sharedWorkspace().iconForFile(&bundle_path))
}

#[cfg(target_os = "macos")]
fn process_image(pid: i32) -> Option<objc2::rc::Retained<objc2_app_kit::NSImage>> {
    use objc2_app_kit::NSRunningApplication;

    if let Some(icon) = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .and_then(|app| app.icon())
    {
        return Some(icon);
    }
    let executable = process_executable(pid)?;
    let own_bundle = app_bundles(&executable).next();
    own_bundle
        .and_then(|bundle| bundled_app_icon(bundle, Some(&executable)))
        .or_else(|| bundled_app_icon(embedded_app_owner(&executable)?, None))
}

#[cfg(target_os = "macos")]
fn load_process_icon(pid: i32, cx: &App, size: isize) -> Option<Arc<RenderImage>> {
    use objc2::AnyThread;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext,
    };
    use objc2_foundation::{NSDictionary, NSPoint, NSRect, NSSize};

    objc2::rc::autoreleasepool(|_| {
        let icon = process_image(pid)?;
        // Rasterize once large enough for the 96pt focus icon at 2x; the
        // source app icon may contain many large TIFF representations.
        let bitmap = unsafe {
            NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
                NSBitmapImageRep::alloc(), std::ptr::null_mut(),
                size, size, 8, 4, true, false,
                NSDeviceRGBColorSpace, 0, 0,
            )?
        };
        let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
        let previous = NSGraphicsContext::currentContext();
        NSGraphicsContext::setCurrentContext(Some(&context));
        icon.drawInRect(NSRect::new(
            NSPoint::new(0.0, 0.0),
            NSSize::new(size as f64, size as f64),
        ));
        NSGraphicsContext::setCurrentContext(previous.as_deref());
        let data = unsafe {
            bitmap.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                &NSDictionary::new(),
            )?
        };
        gpui::Image::from_bytes(gpui::ImageFormat::Png, data.to_vec())
            .to_image_data(cx.svg_renderer())
            .ok()
    })
}

impl MonitorState {
    #[cfg(target_os = "macos")]
    fn refresh_process_icons(&mut self, cx: &App) {
        use std::collections::HashSet;

        let now = Instant::now();
        let mut seen = HashSet::new();
        let mut candidates = Vec::new();
        for kind in std::iter::once(self.metric).chain(METRIC_KINDS) {
            if kind == MetricKind::Network {
                continue;
            }
            for item in self.snapshot.items_for(kind) {
                if let Some(pid) = process_pid(&item.id) {
                    if seen.insert(item.id.as_str()) {
                        candidates.push((item, pid));
                    }
                }
            }
        }
        self.process_icons
            .retain(|id, _| seen.contains(id.as_str()));
        candidates.retain(|(item, _)| {
            self.process_icons
                .get(&item.id)
                .is_none_or(|entry| entry.label != item.label || entry.refresh_at <= now)
        });
        candidates.sort_by_key(|(item, _)| self.process_icons.contains_key(&item.id));
        for (item, pid) in candidates.into_iter().take(8) {
            let image = load_process_icon(pid, cx, CELL_ICON_RASTER_SIZE);
            let refresh_at = now + Duration::from_secs(if image.is_some() { 120 } else { 45 });
            self.process_icons.insert(
                item.id.clone(),
                ProcessIcon {
                    label: item.label.clone(),
                    image,
                    refresh_at,
                },
            );
        }
    }

    fn native_icon(&self, id: &str, label: &str) -> Option<Arc<RenderImage>> {
        #[cfg(target_os = "macos")]
        {
            self.process_icons
                .get(id)
                .filter(|entry| entry.label == label)?
                .image
                .clone()
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (id, label);
            None
        }
    }

    fn render_cell_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let area = div()
            .id("cell-area")
            .debug_selector(|| "cell-area".into())
            .flex_1()
            .relative()
            .overflow_hidden()
            .rounded_lg()
            .when(self.preferences.gray_background(), |area| {
                area.bg(rgb(CARD_BG))
            });

        if !self.has_snapshot {
            return area.child(placeholder("Sampling system metrics..."));
        }

        if self.cells.is_empty() && self.focus.is_none() {
            return area.child(placeholder(format!(
                "No {} activity detected",
                self.metric.title()
            )));
        }

        // A snapshot of the animated state for the paint closure.
        let max_target_radius = self
            .cells
            .values()
            .map(|anim| anim.target_r)
            .fold(0.0_f32, f32::max);
        let mut cells: Vec<RenderCell> = self
            .cells
            .iter()
            .filter(|(_, anim)| anim.r >= 0.5)
            .map(|(id, anim)| {
                let label = anim.label.clone();
                let gray_tone = if max_target_radius > 0.0 {
                    (anim.target_r / max_target_radius).powi(2).clamp(0.0, 1.0)
                } else {
                    1.0
                };
                RenderCell {
                    label: label.clone(),
                    value: anim.value,
                    x: anim.x,
                    y: anim.y,
                    r: anim.r,
                    shape: anim.shape.clone(),
                    shape_radius: anim.shape_radius,
                    seed: anim.seed,
                    gray_tone,
                    is_process: process_pid(id).is_some(),
                    hover: anim.hover,
                    icon: self.native_icon(id, &label),
                }
            })
            .collect();
        // Cells with more hover progress paint later, so a rising cell sits
        // above its neighbors while it animates.
        cells.sort_by(|left, right| left.hover.total_cmp(&right.hover));
        let metric = self.metric;
        let layout_offset = self.layout_offset;
        let hide_grid = self
            .focus
            .as_ref()
            .is_some_and(|focus| !focus.closing && focus.progress >= FOCUS_DETAILS_AT);
        let gray_cells = self.preferences.gray_cells();
        let cell_area_bounds = self.cell_area_bounds.clone();
        let focus_paint = self.focus.as_ref().map(|focus| FocusPaint {
            target_points: focus.target_points.clone(),
            target_angles: focus.target_angles.clone(),
            seed: focus.seed,
            gray_tone: focus.gray_tone,
            progress: focus.progress,
        });
        let focus_overlay = self.render_focus_overlay(cx);

        let move_listener = cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            this.update_hover(event.position, cx);
        });
        let exit_listener = cx.listener(|this, _: &MouseExitEvent, _, cx| {
            this.clear_hover(cx);
        });
        let click_listener = cx.listener(|this, event: &ClickEvent, _, cx| {
            this.focus_cell_at(event.position(), cx);
        });

        area.child(
            canvas(
                move |bounds, _, _| {
                    *cell_area_bounds.borrow_mut() = Some(bounds);
                },
                move |bounds, _, window, cx| {
                    let origin = bounds.origin + point(px(0.0), px(layout_offset));
                    if !hide_grid {
                        for cell in &cells {
                            paint_cell(
                                window,
                                cx,
                                CellPaint {
                                    origin,
                                    label: &cell.label,
                                    value: cell.value,
                                    x: cell.x,
                                    y: cell.y,
                                    r: cell.r,
                                    seed: cell.seed,
                                    shape: &cell.shape,
                                    shape_radius: cell.shape_radius,
                                    gray_tone: cell.gray_tone,
                                    is_process: cell.is_process,
                                    hover: cell.hover,
                                    icon: cell.icon.as_ref(),
                                    metric,
                                    gray: gray_cells,
                                },
                            );
                        }
                    }
                    if let Some(focus) = &focus_paint {
                        paint_focus_cell(window, bounds, focus, gray_cells);
                    }
                },
            )
            .size_full(),
        )
        .when_some(focus_overlay, |area, overlay| area.child(overlay))
        .on_mouse_move(move_listener)
        .on_mouse_exit(exit_listener)
        .on_click(click_listener)
    }
}

fn format_duration(seconds: u64) -> String {
    if seconds < 60 {
        return format!("{seconds}s");
    }
    if seconds < 3600 {
        return format!("{}m {}s", seconds / 60, seconds % 60);
    }
    if seconds < 86_400 {
        return format!("{}h {}m", seconds / 3600, seconds % 3600 / 60);
    }
    format!("{}d {}h", seconds / 86_400, seconds % 86_400 / 3600)
}

fn focus_stat(label: &'static str, value: String, gray: bool) -> impl IntoElement {
    div()
        .min_w(px(96.))
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(11.))
                .text_color(cell_secondary(gray))
                .child(label),
        )
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::BOLD)
                .text_color(cell_foreground(gray))
                .child(value),
        )
}

fn focus_detail_row(label: &'static str, value: String, gray: bool) -> impl IntoElement {
    div()
        .flex()
        .items_start()
        .gap_2()
        .text_size(px(12.))
        .child(
            div()
                .w(px(106.))
                .flex_shrink_0()
                .text_color(cell_secondary(gray))
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(cell_foreground(gray))
                .child(value),
        )
}

fn format_metric_reading(kind: MetricKind, value: f64) -> String {
    match kind {
        MetricKind::Cpu => format!("CPU {}", format_percent(value)),
        MetricKind::Memory => format!("Memory {}", format_bytes(value)),
        MetricKind::Network => format!("Network {}", format_rate(value)),
        MetricKind::Disk => format!("Disk {}", format_rate(value)),
    }
}

struct FocusPaint {
    target_points: Vec<(f32, f32)>,
    target_angles: Vec<f32>,
    seed: f32,
    gray_tone: f32,
    progress: f32,
}

fn paint_focus_cell(window: &mut Window, bounds: Bounds<Pixels>, focus: &FocusPaint, gray: bool) {
    let progress = focus.progress.clamp(0.0, 1.0);
    let width = bounds.size.width.as_f32();
    let height = bounds.size.height.as_f32();
    if progress >= 0.9999 {
        paint_rounded_rectangle(
            window,
            bounds,
            0.0,
            0.0,
            width,
            height,
            FOCUS_CORNER_RADIUS,
            cell_color(focus.seed, gray, focus.gray_tone),
        );
        return;
    }
    if focus.target_points.len() < 3 || focus.target_points.len() != focus.target_angles.len() {
        return;
    }
    if progress <= 0.0001 {
        let points: Vec<Point<Pixels>> = focus
            .target_points
            .iter()
            .map(|&(x, y)| bounds.origin + point(px(x), px(y)))
            .collect();
        let mut builder = PathBuilder::fill();
        builder.add_polygon(&points, true);
        if let Ok(path) = builder.build() {
            window.paint_path(path, cell_color(focus.seed, gray, focus.gray_tone));
        }
        return;
    }
    let points: Vec<Point<Pixels>> = focus_morph_points(
        &focus.target_points,
        &focus.target_angles,
        width,
        height,
        progress,
    )
    .into_iter()
    .map(|(x, y)| bounds.origin + point(px(x), px(y)))
    .collect();
    let mut builder = PathBuilder::fill();
    builder.add_polygon(&points, true);
    if let Ok(path) = builder.build() {
        window.paint_path(path, cell_color(focus.seed, gray, focus.gray_tone));
    }
}

fn focus_morph_points(
    target_points: &[(f32, f32)],
    target_angles: &[f32],
    width: f32,
    height: f32,
    progress: f32,
) -> Vec<(f32, f32)> {
    if target_points.len() != target_angles.len() {
        return Vec::new();
    }
    if progress <= 0.0001 {
        return target_points.to_vec();
    }
    let source = rounded_rectangle_outline(width, height, FOCUS_CORNER_RADIUS);
    let center_x = width * 0.5;
    let center_y = height * 0.5;
    target_points
        .iter()
        .zip(target_angles)
        .map(|(&(tx, ty), &angle)| {
            let ux = angle.cos();
            let uy = angle.sin();
            let distance = ray_polygon_distance(&source, ux, uy).unwrap_or(0.0);
            let sx = center_x + ux * distance;
            let sy = center_y + uy * distance;
            (tx + (sx - tx) * progress, ty + (sy - ty) * progress)
        })
        .collect()
}

fn subdivide_outline(outline: &[(f32, f32)], min_points: usize) -> Vec<(f32, f32)> {
    if outline.len() < 3 || outline.len() >= min_points {
        return outline.to_vec();
    }
    let perimeter: f32 = (0..outline.len())
        .map(|index| {
            let a = outline[index];
            let b = outline[(index + 1) % outline.len()];
            (b.0 - a.0).hypot(b.1 - a.1)
        })
        .sum();
    if perimeter <= 0.0 {
        return outline.to_vec();
    }
    let step = perimeter / min_points as f32;
    let mut points = Vec::with_capacity(min_points + outline.len());
    for index in 0..outline.len() {
        let a = outline[index];
        let b = outline[(index + 1) % outline.len()];
        points.push(a);
        let length = (b.0 - a.0).hypot(b.1 - a.1);
        let segments = ((length / step).round() as usize).max(1);
        for part in 1..segments {
            let t = part as f32 / segments as f32;
            points.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
        }
    }
    points
}

fn rounded_rectangle_outline(width: f32, height: f32, radius: f32) -> Vec<(f32, f32)> {
    let half_width = width * 0.5;
    let half_height = height * 0.5;
    let radius = radius.min(half_width).min(half_height);
    if radius <= 0.01 {
        return vec![
            (-half_width, -half_height),
            (half_width, -half_height),
            (half_width, half_height),
            (-half_width, half_height),
        ];
    }
    let mut points = Vec::new();
    let segments = 8usize;
    let mut arc = |center_x: f32, center_y: f32, start: f32, end: f32| {
        for step in 0..=segments {
            let angle = start + (end - start) * step as f32 / segments as f32;
            points.push((
                center_x + radius * angle.cos(),
                center_y + radius * angle.sin(),
            ));
        }
    };
    arc(
        half_width - radius,
        -half_height + radius,
        -std::f32::consts::FRAC_PI_2,
        0.0,
    );
    arc(
        half_width - radius,
        half_height - radius,
        0.0,
        std::f32::consts::FRAC_PI_2,
    );
    arc(
        -half_width + radius,
        half_height - radius,
        std::f32::consts::FRAC_PI_2,
        std::f32::consts::PI,
    );
    arc(
        -half_width + radius,
        -half_height + radius,
        std::f32::consts::PI,
        3.0 * std::f32::consts::FRAC_PI_2,
    );
    points
}

fn ray_polygon_distance(shape: &[(f32, f32)], dx: f32, dy: f32) -> Option<f32> {
    let mut nearest = f32::INFINITY;
    let count = shape.len();
    for index in 0..count {
        let (ax, ay) = shape[index];
        let (bx, by) = shape[(index + 1) % count];
        let edge_x = bx - ax;
        let edge_y = by - ay;
        let denominator = dx * edge_y - dy * edge_x;
        if denominator.abs() < 1e-6 {
            continue;
        }
        let t = (ax * edge_y - ay * edge_x) / denominator;
        let s = (ax * dy - ay * dx) / denominator;
        if t > 1e-4 && (-1e-4..=1.0001).contains(&s) {
            nearest = nearest.min(t);
        }
    }
    nearest.is_finite().then_some(nearest)
}

fn paint_rounded_rectangle(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
    radius: f32,
    color: Hsla,
) {
    let at = |x: f32, y: f32| point(px(x), px(y));
    let radius = radius
        .max(0.0)
        .min((right - left) * 0.5)
        .min((bottom - top) * 0.5);
    let mut builder = PathBuilder::fill();
    if radius < 0.01 {
        builder.add_polygon(
            &[
                bounds.origin + at(left, top),
                bounds.origin + at(right, top),
                bounds.origin + at(right, bottom),
                bounds.origin + at(left, bottom),
            ],
            true,
        );
    } else {
        builder.move_to(bounds.origin + at(left + radius, top));
        builder.line_to(bounds.origin + at(right - radius, top));
        builder.curve_to(
            bounds.origin + at(right, top + radius),
            bounds.origin + at(right, top),
        );
        builder.line_to(bounds.origin + at(right, bottom - radius));
        builder.curve_to(
            bounds.origin + at(right - radius, bottom),
            bounds.origin + at(right, bottom),
        );
        builder.line_to(bounds.origin + at(left + radius, bottom));
        builder.curve_to(
            bounds.origin + at(left, bottom - radius),
            bounds.origin + at(left, bottom),
        );
        builder.line_to(bounds.origin + at(left, top + radius));
        builder.curve_to(
            bounds.origin + at(left + radius, top),
            bounds.origin + at(left, top),
        );
        builder.close();
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

/// Ray-casting point-in-polygon test. Cell outlines are convex, but the
/// general form costs nothing extra and also copes with the legacy shapes.
fn point_in_polygon(x: f32, y: f32, polygon: &[(f32, f32)]) -> bool {
    if polygon.len() < 3 {
        return false;
    }
    let mut inside = false;
    let mut previous = polygon[polygon.len() - 1];
    for &current in polygon {
        let crosses = (current.1 > y) != (previous.1 > y);
        if crosses {
            let intersection_x =
                (previous.0 - current.0) * (y - current.1) / (previous.1 - current.1) + current.0;
            if x < intersection_x {
                inside = !inside;
            }
        }
        previous = current;
    }
    inside
}

/// Split the full cell canvas into the usage-scaled strip (returned along
/// with its area) and the blank space above it. The strip is anchored to the
/// bottom, so the top gap is exactly `1 - fraction` of the canvas.
fn occupied_cell_area(full: (f32, f32), fraction: f32) -> ((f32, f32), f32) {
    let fraction = fraction.clamp(0.0, 1.0);
    let height = full.1 * fraction;
    ((full.0, height), full.1 - height)
}

struct RenderCell {
    label: String,
    value: f64,
    x: f32,
    y: f32,
    r: f32,
    shape: Vec<(f32, f32)>,
    shape_radius: f32,
    seed: f32,
    gray_tone: f32,
    is_process: bool,
    hover: f32,
    icon: Option<Arc<RenderImage>>,
}

struct CellPaint<'a> {
    origin: Point<Pixels>,
    label: &'a str,
    value: f64,
    x: f32,
    y: f32,
    r: f32,
    seed: f32,
    shape: &'a [(f32, f32)],
    shape_radius: f32,
    gray_tone: f32,
    is_process: bool,
    hover: f32,
    icon: Option<&'a Arc<RenderImage>>,
    metric: MetricKind,
    gray: bool,
}

fn back_chevron(color: Hsla) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, _| {
            let width = bounds.size.width.as_f32();
            let height = bounds.size.height.as_f32();
            let at = |x: f32, y: f32| bounds.origin + point(px(width * x), px(height * y));
            let mut builder = PathBuilder::fill().with_style(PathStyle::Stroke(StrokeOptions {
                line_width: 2.0,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            }));
            builder.move_to(at(0.64, 0.22));
            builder.line_to(at(0.36, 0.50));
            builder.line_to(at(0.64, 0.78));
            if let Ok(path) = builder.build() {
                window.paint_path(path, color);
            }
        },
    )
    .size(px(18.))
}

fn paint_cell(window: &mut Window, cx: &mut App, cell: CellPaint) {
    let hover = cell.hover.clamp(0.0, 1.0);
    let lift = CELL_HOVER_LIFT * hover;
    let cell_origin = cell.origin + point(px(cell.x), px(cell.y - lift));
    let scale = if cell.shape_radius > 0.0 {
        (cell.r / cell.shape_radius).max(0.0) * (1.0 + (CELL_HOVER_SCALE - 1.0) * hover)
    } else {
        0.0
    };
    let points: Vec<Point<Pixels>> = cell
        .shape
        .iter()
        .map(|&(x, y)| point(px(x * scale), px(y * scale)))
        .collect();
    if points.len() < 3 {
        return;
    }
    if hover > 0.01 {
        let shadow_origin = cell.origin
            + point(
                px(cell.x),
                px(cell.y - lift + CELL_HOVER_SHADOW_OFFSET * hover),
            );
        let shadow_points: Vec<_> = points.iter().map(|&p| shadow_origin + p).collect();
        let mut shadow = PathBuilder::fill();
        shadow.add_polygon(&shadow_points, true);
        if let Ok(path) = shadow.build() {
            window.paint_path(path, rgb(0x1f2328).opacity(0.18 * hover));
        }
    }
    let window_points: Vec<_> = points.iter().map(|&p| cell_origin + p).collect();
    let mut builder = PathBuilder::fill();
    builder.add_polygon(&window_points, true);
    if let Ok(path) = builder.build() {
        // Paths are inset half a seam by the layout, so the white background
        // shows through as a clean membrane between neighboring cells.
        window.paint_path(path, cell_color(cell.seed, cell.gray, cell.gray_tone));
    }

    if !cell.is_process && cell.r < LABEL_MIN_RADIUS {
        return;
    }
    let outline: Vec<_> = points
        .iter()
        .map(|p| (p.x.as_f32(), p.y.as_f32()))
        .collect();
    let value = (cell.r >= VALUE_MIN_RADIUS).then(|| match cell.metric {
        MetricKind::Cpu => format_percent(cell.value),
        MetricKind::Memory => format_bytes(cell.value),
        MetricKind::Network | MetricKind::Disk => format_rate(cell.value),
    });
    let content = layout_cell_content(
        window,
        &outline,
        cell.label,
        value.as_deref(),
        cell.r,
        cell.is_process,
        cell.icon.is_some(),
    );
    if let Some(icon) = content.icon {
        paint_cell_icon(window, icon + cell_origin, cell.icon);
    }
    for row in content.rows {
        let bounds = row.bounds + cell_origin;
        paint_text(
            window,
            cx,
            &row.text,
            bounds.origin + point(bounds.size.width / 2.0, px(0.0)),
            bounds.size.width.as_f32(),
            if row.is_value {
                VALUE_FONT_SIZE
            } else {
                LABEL_FONT_SIZE
            },
            if row.is_value {
                FontWeight::NORMAL
            } else {
                FontWeight::SEMIBOLD
            },
            if row.is_value {
                if cell.gray {
                    rgb(0x4b5563).into()
                } else {
                    rgb(0xe7edf6).into()
                }
            } else if cell.gray {
                rgb(ROOT_TEXT).into()
            } else {
                rgb(0xffffff).into()
            },
        );
    }
}

#[derive(Default)]
struct CellContent {
    icon: Option<Bounds<Pixels>>,
    rows: Vec<CellTextRow>,
}

struct CellTextRow {
    text: String,
    bounds: Bounds<Pixels>,
    is_value: bool,
}

fn layout_cell_content(
    window: &mut Window,
    outline: &[(f32, f32)],
    label: &str,
    value: Option<&str>,
    radius: f32,
    is_process: bool,
    has_icon: bool,
) -> CellContent {
    if radius >= LABEL_MIN_RADIUS {
        for value in value.map(Some).into_iter().chain(std::iter::once(None)) {
            if let Some(content) = layout_cell_stack(window, outline, label, value, has_icon) {
                return content;
            }
        }
    }
    CellContent {
        icon: is_process.then(|| centered_icon(outline)).flatten(),
        rows: Vec::new(),
    }
}

fn layout_cell_stack(
    window: &mut Window,
    outline: &[(f32, f32)],
    label: &str,
    value: Option<&str>,
    has_icon: bool,
) -> Option<CellContent> {
    let label_lh = LABEL_FONT_SIZE * TEXT_LINE_HEIGHT;
    let value_lh = VALUE_FONT_SIZE * TEXT_LINE_HEIGHT;
    let icon_height = if has_icon {
        CELL_ICON_SIZE + CELL_ICON_GAP
    } else {
        0.0
    };
    let value_height = if value.is_some() {
        TEXT_VALUE_GAP + value_lh
    } else {
        0.0
    };
    let mut shortened = None;
    for count in 1..=LABEL_MAX_LINES {
        let height = icon_height + count as f32 * label_lh + value_height;
        let Some(top) = best_text_top(outline, height) else {
            break;
        };
        let icon = if has_icon {
            let Some(bounds) = icon_at(outline, top, CELL_ICON_SIZE) else {
                continue;
            };
            Some(bounds)
        } else {
            None
        };
        let label_top = top + icon_height;
        let Some(bands) = (0..count)
            .map(|i| text_band(outline, label_top + i as f32 * label_lh, label_lh))
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        let lines = wrap_text(
            window,
            label,
            LABEL_FONT_SIZE,
            FontWeight::SEMIBOLD,
            count,
            |i| bands[i].size.width.as_f32(),
        );
        if lines.len() != count
            || lines.iter().zip(&bands).any(|(line, bounds)| {
                line.is_empty()
                    || measure_text(window, line, LABEL_FONT_SIZE, FontWeight::SEMIBOLD)
                        > bounds.size.width.as_f32()
            })
        {
            continue;
        }
        let complete = lines
            .iter()
            .flat_map(|row| row.chars())
            .filter(|c| !c.is_whitespace())
            .eq(label.chars().filter(|c| !c.is_whitespace()));
        if has_icon && !complete {
            continue;
        }
        let mut rows: Vec<_> = lines
            .into_iter()
            .zip(bands)
            .map(|(text, bounds)| CellTextRow {
                text,
                bounds,
                is_value: false,
            })
            .collect();
        if let Some(value) = value {
            let y = label_top + count as f32 * label_lh + TEXT_VALUE_GAP;
            let Some(bounds) = text_band(outline, y, value_lh) else {
                continue;
            };
            if measure_text(window, value, VALUE_FONT_SIZE, FontWeight::NORMAL)
                > bounds.size.width.as_f32()
            {
                continue;
            }
            rows.push(CellTextRow {
                text: value.to_string(),
                bounds,
                is_value: true,
            });
        }
        let content = CellContent { icon, rows };
        if complete {
            return Some(content);
        }
        shortened = Some(content);
    }
    shortened
}

fn text_band(outline: &[(f32, f32)], top: f32, height: f32) -> Option<Bounds<Pixels>> {
    let (left, right) = content_span(outline, top, height)?;
    Some(Bounds::new(
        point(px(left), px(top)),
        size(px(right - left), px(height)),
    ))
}

fn icon_at(outline: &[(f32, f32)], top: f32, edge: f32) -> Option<Bounds<Pixels>> {
    let (left, right) = content_span(outline, top, edge)?;
    (right - left >= edge).then(|| {
        Bounds::new(
            point(px((left + right - edge) / 2.0), px(top)),
            size(px(edge), px(edge)),
        )
    })
}

fn centered_icon(outline: &[(f32, f32)]) -> Option<Bounds<Pixels>> {
    let (top, bottom) = outline_y_bounds(outline);
    for edge in [CELL_ICON_SIZE, 16.0, 12.0, 8.0] {
        let first = top + TEXT_EDGE_MARGIN;
        let last = bottom - TEXT_EDGE_MARGIN - edge;
        if first > last {
            continue;
        }
        let center = (first + last) * 0.5;
        if let Some(icon) = icon_at(outline, center, edge) {
            return Some(icon);
        }
        for i in 1..=8 {
            let offset = (last - first) * i as f32 / 16.0;
            if let Some(icon) = icon_at(outline, center - offset, edge)
                .or_else(|| icon_at(outline, center + offset, edge))
            {
                return Some(icon);
            }
        }
    }
    None
}

fn paint_cell_icon(window: &mut Window, bounds: Bounds<Pixels>, icon: Option<&Arc<RenderImage>>) {
    if let Some(icon) = icon {
        if window
            .paint_image(bounds, bounds, Default::default(), icon.clone(), 0, false)
            .is_ok()
        {
            return;
        }
    }
    let edge = bounds.size.width.as_f32();
    let mut builder = PathBuilder::fill();
    let at = |x, y| bounds.origin + point(px(edge * x), px(edge * y));
    builder.add_polygon(
        &[at(0.0, 0.13), at(1.0, 0.13), at(1.0, 0.87), at(0.0, 0.87)],
        true,
    );
    if let Ok(path) = builder.build() {
        window.paint_path(path, rgb(0x223047));
    }
    let mut glyph = PathBuilder::fill();
    glyph.add_polygon(
        &[
            at(0.22, 0.31),
            at(0.48, 0.50),
            at(0.22, 0.69),
            at(0.16, 0.60),
            at(0.31, 0.50),
            at(0.16, 0.40),
        ],
        true,
    );
    if let Ok(path) = glyph.build() {
        window.paint_path(path, rgb(0xffffff));
    }
    window.paint_quad(fill(
        Bounds::new(at(0.52, 0.60), size(px(edge * 0.30), px(edge * 0.09))),
        rgb(0xffffff),
    ));
}

fn paint_text(
    window: &mut Window,
    cx: &mut App,
    text: &str,
    top_center: Point<Pixels>,
    width: f32,
    size: f32,
    weight: FontWeight,
    color: Hsla,
) {
    let font_size = px(size);
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        font_size,
        &[TextRun {
            len: text.len(),
            font: Font {
                weight,
                ..Default::default()
            },
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    let result = line.paint(
        top_center - point(px(width / 2.0), px(0.0)),
        font_size * TEXT_LINE_HEIGHT,
        TextAlign::Center,
        Some(px(width)),
        window,
        cx,
    );
    if let Err(err) = result {
        log::error!("paint_text failed for {:?}: {:?}", text, err);
    }
}

/// Horizontal span of the convex cell outline at local height `y`: the
/// x-range of the scanline's intersection with the polygon. Returns None
/// outside the outline.
fn row_span(outline: &[(f32, f32)], y: f32) -> Option<(f32, f32)> {
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let n = outline.len();
    for i in 0..n {
        let (x0, y0) = outline[i];
        let (x1, y1) = outline[(i + 1) % n];
        if (y0 <= y && y1 > y) || (y1 <= y && y0 > y) {
            let t = (y - y0) / (y1 - y0);
            let x = x0 + t * (x1 - x0);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
    }
    (min_x <= max_x).then_some((min_x, max_x))
}

/// Usable text width at local height `y`: the row span minus the edge
/// margin on both sides (the rounded corners pull inward from the polygon).
fn row_width(outline: &[(f32, f32)], y: f32) -> f32 {
    row_span(outline, y)
        .map(|(a, b)| (b - a) - 2.0 * TEXT_EDGE_MARGIN)
        .filter(|w| *w > 0.0)
        .unwrap_or(0.0)
}

fn outline_y_bounds(outline: &[(f32, f32)]) -> (f32, f32) {
    outline.iter().fold(
        (f32::INFINITY, f32::NEG_INFINITY),
        |(top, bottom), &(_, y)| (top.min(y), bottom.max(y)),
    )
}

fn content_span(outline: &[(f32, f32)], top: f32, height: f32) -> Option<(f32, f32)> {
    let band_top = top - TEXT_EDGE_MARGIN;
    let band_bottom = top + height + TEXT_EDGE_MARGIN;
    let (min_y, max_y) = outline_y_bounds(outline);
    if band_top < min_y - 1e-4 || band_bottom > max_y + 1e-4 {
        return None;
    }
    let edges = || {
        outline
            .iter()
            .copied()
            .zip(outline.iter().copied().cycle().skip(1))
    };
    let clockwise = edges()
        .map(|((x0, y0), (x1, y1))| x0 * y1 - x1 * y0)
        .sum::<f32>()
        > 0.0;
    let mut left = f32::NEG_INFINITY;
    let mut right = f32::INFINITY;
    // A slanted edge can be tighter at either end of the band, not just at its center.
    for ((x0, y0), (x1, y1)) in edges() {
        let low = y0.min(y1).max(band_top);
        let high = y0.max(y1).min(band_bottom);
        if high < low || y0 == y1 {
            continue;
        }
        let x_at = |y| x0 + (x1 - x0) * ((y - y0) / (y1 - y0));
        if (y1 > y0) == clockwise {
            right = right.min(x_at(low)).min(x_at(high));
        } else {
            left = left.max(x_at(low)).max(x_at(high));
        }
    }
    left += TEXT_EDGE_MARGIN;
    right -= TEXT_EDGE_MARGIN;
    (left.is_finite() && right.is_finite() && left < right).then_some((left, right))
}

/// Vertical placement of a text block of `height`: the placement nearest the
/// vertical middle whose rows can all hold text; text only leaves the middle
/// when the shape is too narrow there, in which case the block follows the
/// widest part of the shape.
fn best_text_top(outline: &[(f32, f32)], height: f32) -> Option<f32> {
    let top = outline.iter().map(|p| p.1).fold(f32::INFINITY, f32::min) + TEXT_EDGE_MARGIN;
    let bottom = outline
        .iter()
        .map(|p| p.1)
        .fold(f32::NEG_INFINITY, f32::max)
        - TEXT_EDGE_MARGIN;
    let slack = bottom - top - height;
    if slack < 0.0 {
        return None;
    }
    let mid = top + slack / 2.0;
    if content_span(outline, mid, height).is_some_and(|(a, b)| b - a >= MIN_USEFUL_ROW) {
        return Some(mid);
    }
    const STEPS: usize = 16;
    const SAMPLES: usize = 4;
    let mut centered: Option<(f32, f32)> = None; // (-|dist to mid|, top)
    let mut best: Option<(f32, f32, f32)> = None; // (narrowest, -|dist to mid|, top)
    for i in 0..=STEPS {
        let candidate = top + slack * i as f32 / STEPS as f32;
        let mut narrowest = f32::INFINITY;
        for j in 0..=SAMPLES {
            let y = candidate + height * j as f32 / SAMPLES as f32;
            narrowest = narrowest.min(row_width(outline, y));
        }
        let dist = -(candidate - mid).abs();
        if narrowest >= MIN_USEFUL_ROW {
            if centered.map_or(true, |(d, _)| dist > d) {
                centered = Some((dist, candidate));
            }
        }
        let better = match best {
            None => true,
            Some((w, t, _)) => narrowest > w + 1e-4 || (narrowest > w - 1e-4 && dist > t),
        };
        if better {
            best = Some((narrowest, dist, candidate));
        }
    }
    if let Some((_, top)) = centered {
        return Some(top);
    }
    best.map(|(_, _, top)| top)
}

fn measure_text(window: &mut Window, text: &str, size: f32, weight: FontWeight) -> f32 {
    let line = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(size),
        &[TextRun {
            len: text.len(),
            font: Font {
                weight,
                ..Default::default()
            },
            color: rgb(0).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }],
        None,
    );
    line.width.as_f32().max(0.0)
}

/// Truncates `text` with an ellipsis until it fits within `max_width`.
fn ellipsize_to_width(
    window: &mut Window,
    text: &str,
    size: f32,
    weight: FontWeight,
    max_width: f32,
) -> String {
    if measure_text(window, text, size, weight) <= max_width {
        return text.to_string();
    }
    let mut prefix = text.strip_suffix('…').unwrap_or(text).to_string();
    loop {
        let candidate = format!("{}…", prefix.trim_end());
        if measure_text(window, &candidate, size, weight) <= max_width {
            return candidate;
        }
        if prefix.pop().is_none() {
            return String::new();
        }
    }
}

/// Greedy word wrap driven by real font measurements. `width_of(i)` gives
/// the maximum width of line `i` — irregular cells are narrower near their
/// top and bottom, so every line gets its own budget. Words too long for a
/// line are hard-broken; once `max_lines` run out the last line is
/// ellipsized so the cut is visible.
fn wrap_text(
    window: &mut Window,
    text: &str,
    size: f32,
    weight: FontWeight,
    max_lines: usize,
    width_of: impl Fn(usize) -> f32,
) -> Vec<String> {
    let text = text.trim();
    if max_lines > 0 && !text.is_empty() && measure_text(window, text, size, weight) <= width_of(0)
    {
        return vec![text.to_string()];
    }
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut queue: std::collections::VecDeque<char> = normalized.chars().collect();
    let mut lines: Vec<String> = Vec::new();

    while !queue.is_empty() && lines.len() < max_lines {
        let width = width_of(lines.len());
        let mut line = String::new();
        let mut last_break: Option<usize> = None;
        while let Some(&ch) = queue.front() {
            if ch == ' ' {
                queue.pop_front();
                if line.is_empty() {
                    continue;
                }
                last_break = Some(line.len());
                line.push(' ');
                continue;
            }
            line.push(ch);
            queue.pop_front();
            if measure_text(window, &line, size, weight) > width {
                line.pop();
                queue.push_front(ch);
                if let Some(at) = last_break.filter(|&at| at > 0) {
                    // Roll the unfinished word back to start the next line.
                    let tail = line[at + 1..].to_string();
                    line.truncate(at);
                    for c in tail.chars().rev() {
                        queue.push_front(c);
                    }
                } else if line.is_empty() {
                    // A single glyph is already too wide (tiny cell); force it
                    // in so wrapping always terminates.
                    line.push(ch);
                    queue.pop_front();
                }
                break;
            }
        }
        lines.push(line);
    }

    if !queue.is_empty() {
        let width = width_of(lines.len().saturating_sub(1));
        if let Some(last) = lines.last_mut() {
            // Content was cut, so the ellipsis is mandatory: feed the
            // already-suffixed string so ellipsize_to_width only ever
            // shrinks, never drops the marker.
            let with_ellipsis = format!("{}…", last);
            *last = ellipsize_to_width(window, &with_ellipsis, size, weight, width);
        }
    }
    lines
}

fn placeholder(text: impl Into<SharedString>) -> impl IntoElement {
    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .text_color(rgb(MUTED_TEXT))
        .child(text.into())
}

fn cell_seed(id: &str) -> f32 {
    let hash = id
        .bytes()
        .fold(7u32, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u32));
    (hash % 360) as f32
}

fn cell_color(seed: f32, gray: bool, gray_tone: f32) -> Hsla {
    if gray {
        return gray_cell_color(gray_tone);
    }
    // 高饱和调色板：细胞在白色主题下要一眼读出颜色差异，
    // 灰调色（旧 PALETTE 的一半饱和度 max-min < 80）会被看成浅灰。
    const PALETTE: [u32; 8] = [
        0x3e7bd6, 0x2ea26a, 0xdf7f3a, 0x9257c6, 0x1ea9a0, 0xd95c7e, 0xc2a233, 0x5f6fd8,
    ];
    rgb(PALETTE[(seed as usize) % PALETTE.len()]).into()
}

fn gray_cell_color(size_ratio: f32) -> Hsla {
    const LIGHT: [u32; 3] = [0xd9, 0xdd, 0xe3];
    const DARK: [u32; 3] = [0xbf, 0xc6, 0xcf];
    let tone = size_ratio.clamp(0.0, 1.0);
    let channel = |index: usize| {
        (LIGHT[index] as f32 + (DARK[index] as f32 - LIGHT[index] as f32) * tone).round() as u32
    };
    rgb((channel(0) << 16) | (channel(1) << 8) | channel(2)).into()
}

fn cell_foreground(gray: bool) -> Hsla {
    if gray {
        rgb(ROOT_TEXT).into()
    } else {
        rgb(0xffffff).into()
    }
}

fn cell_secondary(gray: bool) -> Hsla {
    if gray {
        rgb(0x4b5563).into()
    } else {
        rgb(0xffffff).opacity(0.72).into()
    }
}

fn cell_divider(gray: bool) -> Hsla {
    if gray {
        rgb(0x000000).opacity(0.12).into()
    } else {
        rgb(0xffffff).opacity(0.22).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_updates_do_not_rescale_the_cells() {
        let mut state = state_with_histories(4);
        assert!(state.preferences.set_scale_to_usage(true));
        let mut snapshot = Snapshot::empty();
        snapshot.cpu_percent = 40.0;
        state.apply_snapshot(snapshot, true, true);
        assert!((state.cell_usage[MetricKind::Cpu.index()] - 0.4).abs() < 1e-5);

        // A cards-only tick may show a very different total, but the cells
        // keep the usage captured at their own refresh.
        let mut snapshot = Snapshot::empty();
        snapshot.cpu_percent = 90.0;
        state.apply_snapshot(snapshot, true, false);
        assert!((state.cell_usage[MetricKind::Cpu.index()] - 0.4).abs() < 1e-5);
        assert!((state.snapshot.cpu_percent - 90.0).abs() < 1e-5);
    }

    #[test]
    fn usage_fraction_reserves_blank_space_above_the_cells() {
        let ((width, height), offset) = occupied_cell_area((900.0, 500.0), 0.4);
        assert_eq!(width, 900.0);
        assert!((height - 200.0).abs() < 1e-4);
        assert!((offset - 300.0).abs() < 1e-4);
        let (_, offset) = occupied_cell_area((900.0, 500.0), 0.0);
        assert_eq!(offset, 500.0);
        let (_, offset) = occupied_cell_area((900.0, 500.0), 1.0);
        assert_eq!(offset, 0.0);
    }

    #[test]
    fn tooltip_lists_process_identity_and_metrics() {
        let mut state = state_with_histories(4);
        state.metric = MetricKind::Cpu;
        state.snapshot.items[MetricKind::Cpu.index()] = vec![cmnd_core::CellItem {
            id: "pid:42".into(),
            label: "worker".into(),
            value: 12.5,
        }];
        state.snapshot.items[MetricKind::Memory.index()] = vec![cmnd_core::CellItem {
            id: "pid:42".into(),
            label: "worker".into(),
            value: 2.0 * 1024.0 * 1024.0 * 1024.0,
        }];
        state.snapshot.items[MetricKind::Disk.index()] = vec![cmnd_core::CellItem {
            id: "pid:42".into(),
            label: "worker".into(),
            value: 1024.0,
        }];
        let cell = CellAnim {
            label: "worker".into(),
            value: 12.5,
            x: 0.0,
            y: 0.0,
            r: 10.0,
            target_x: 0.0,
            target_y: 0.0,
            target_r: 10.0,
            shape: Vec::new(),
            shape_radius: 10.0,
            seed: 0.0,
            hover: 0.0,
        };
        let lines = state.cell_tooltip_lines("pid:42", &cell);
        assert_eq!(lines[0], "PID 42");
        assert_eq!(lines[1], "CPU 12.5%");
        assert_eq!(lines[2], "Memory 2.0 GB");
        assert_eq!(lines[3], "Disk 1.0 KB/s");
    }

    #[test]
    fn focused_cell_animation_expands_and_collapses() {
        let mut state = state_with_histories(4);
        state.focus = Some(FocusCell {
            id: "pid:1".into(),
            label: "browser".into(),
            target_points: vec![(90.0, 190.0), (110.0, 190.0), (110.0, 210.0), (90.0, 210.0)],
            target_angles: vec![-2.356, -0.785, 0.785, 2.356],
            seed: 0.0,
            icon: None,
            gray_tone: 1.0,
            progress: 0.0,
            closing: false,
            killed: false,
            error: None,
        });
        state.animating = true;
        state.step_animation();
        let opening = state.focus.as_ref().unwrap().progress;
        assert!(opening > 0.0 && opening < 1.0, "progress = {opening}");
        for _ in 0..200 {
            state.step_animation();
        }
        assert!(!state.animating);
        assert_eq!(state.focus.as_ref().unwrap().progress, 1.0);

        state.focus.as_mut().unwrap().closing = true;
        state.animating = true;
        state.step_animation();
        let closing = state.focus.as_ref().unwrap().progress;
        assert!(closing > 0.0 && closing < 1.0, "progress = {closing}");
        for _ in 0..200 {
            state.step_animation();
        }
        assert!(state.focus.is_none());
        assert!(state.cell_refresh_resume_at.is_some());
        assert!(!state.animating);
    }

    #[test]
    fn focus_refresh_gate_waits_for_focus_end_and_cooldown() {
        let mut state = state_with_histories(4);
        let now = Instant::now();
        assert!(!state.cell_refresh_blocked(now));
        state.focus = Some(FocusCell {
            id: "pid:1".into(),
            label: "browser".into(),
            target_points: Vec::new(),
            target_angles: Vec::new(),
            seed: 0.0,
            icon: None,
            gray_tone: 1.0,
            progress: 1.0,
            closing: false,
            killed: false,
            error: None,
        });
        assert!(state.cell_refresh_blocked(now));
        state.focus = None;
        state.cell_refresh_resume_at = Some(now + Duration::from_secs(1));
        assert!(state.cell_refresh_blocked(now));
        assert!(state.cell_refresh_blocked(now + Duration::from_millis(500)));
        assert!(!state.cell_refresh_blocked(now + Duration::from_millis(1000)));
    }

    #[test]
    fn focus_morph_starts_exactly_at_the_cell_outline() {
        let outline = [(10.0, 20.0), (40.0, 20.0), (40.0, 60.0), (10.0, 60.0)];
        let center = (25.0, 40.0);
        let points = subdivide_outline(&outline, 24);
        for vertex in outline {
            assert!(
                points.contains(&vertex),
                "subdivision dropped original vertex {vertex:?}"
            );
        }
        let angles: Vec<f32> = points
            .iter()
            .map(|&(x, y)| (y - center.1).atan2(x - center.0))
            .collect();
        let start = focus_morph_points(&points, &angles, 800.0, 500.0, 0.0);
        assert_eq!(start, points);
        let middle = focus_morph_points(&points, &angles, 800.0, 500.0, 0.5);
        let end = focus_morph_points(&points, &angles, 800.0, 500.0, 1.0);
        assert_ne!(start, middle);
        assert_ne!(middle, end);
    }

    #[test]
    fn point_in_polygon_accepts_inside_points_only() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert!(point_in_polygon(5.0, 5.0, &square));
        assert!(!point_in_polygon(-1.0, 5.0, &square));
        let diamond = [(5.0, 0.0), (10.0, 5.0), (5.0, 10.0), (0.0, 5.0)];
        assert!(point_in_polygon(5.0, 5.0, &diamond));
        assert!(!point_in_polygon(1.0, 1.0, &diamond));
    }

    fn test_cell(radius: f32) -> Cell {
        Cell {
            id: "pid:1".into(),
            label: "browser".into(),
            value: 30.0,
            center_x: 100.0,
            center_y: 200.0,
            radius,
            outline: vec![
                [-radius, -radius],
                [radius, -radius],
                [radius, radius],
                [-radius, radius],
            ],
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn embedded_helpers_borrow_only_from_their_owning_app() {
        let owner = Path::new("/Applications/Example.app");
        for executable in [
            "Contents/Frameworks/Example Helper.app/Contents/MacOS/Example Helper",
            "Contents/Helpers/worker",
            "Contents/XPCServices/Worker.xpc/Contents/MacOS/Worker",
            "Contents/Library/LoginItems/Agent.app/Contents/MacOS/Agent",
        ] {
            assert_eq!(embedded_app_owner(&owner.join(executable)), Some(owner));
        }
        for executable in [
            "/usr/bin/worker",
            "/Applications/Example.app/Contents/MacOS/Example",
            "/Applications/Example.app/Contents/Resources/Other.app/Contents/MacOS/Other",
            "/Applications/Example.app/Contents/FrameworksBackup/worker",
        ] {
            assert_eq!(
                embedded_app_owner(Path::new(executable)),
                None,
                "{executable}"
            );
        }
    }

    #[test]
    fn cell_colors_are_stable_per_seed() {
        let a = cell_color(cell_seed("pid:100"), false, 1.0);
        let b = cell_color(cell_seed("pid:100"), false, 1.0);
        assert_eq!(a, b);
        assert_ne!(cell_seed("pid:100"), cell_seed("pid:101"));
        let gray_a = cell_color(cell_seed("pid:100"), true, 0.0);
        let gray_b = cell_color(cell_seed("pid:101"), true, 0.0);
        assert_eq!(gray_a, gray_b);
        assert_ne!(a, gray_a);
        let gray_large = cell_color(cell_seed("pid:100"), true, 1.0);
        assert!(gray_large.l < gray_a.l);
    }

    #[test]
    fn row_span_tracks_the_polygon_outline() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)];
        assert_eq!(row_span(&square, 5.0), Some((0.0, 10.0)));
        assert_eq!(row_span(&square, 5.0).map(|(a, b)| b - a), Some(10.0));
        assert_eq!(row_span(&square, -1.0), None);
        assert_eq!(row_span(&square, 11.0), None);
        // A diamond narrows toward its top vertex.
        let diamond = [(0.0, 10.0), (10.0, 0.0), (20.0, 10.0), (10.0, 20.0)];
        let near_top = row_span(&diamond, 2.0).unwrap();
        let mid = row_span(&diamond, 10.0).unwrap();
        assert!(near_top.1 - near_top.0 < mid.1 - mid.0);
    }

    #[test]
    fn icon_must_fit_the_entire_padded_band() {
        let diamond = [(0.0, -22.0), (22.0, 0.0), (0.0, 22.0), (-22.0, 0.0)];
        assert!(row_width(&diamond, 0.0) > CELL_ICON_SIZE);
        assert!(icon_at(&diamond, -CELL_ICON_SIZE / 2.0, CELL_ICON_SIZE).is_none());
        let icon = centered_icon(&diamond).unwrap();
        assert_eq!(icon.size.width, px(16.0));
        let cell_origin = point(px(44.0), px(68.0));
        let translated = icon + cell_origin;
        assert_eq!(translated.center(), cell_origin);
        let tiny = [(-4.0, -4.0), (4.0, -4.0), (4.0, 4.0), (-4.0, 4.0)];
        assert!(centered_icon(&tiny).is_none());
    }

    #[test]
    fn text_blocks_center_vertically_in_symmetric_cells() {
        let square = [(-10.0, -10.0), (10.0, -10.0), (10.0, 10.0), (-10.0, 10.0)];
        let height = 4.0;
        let top = best_text_top(&square, height).unwrap();
        // Block [top, top+height] must sit in the vertical middle.
        assert!((top - (-height / 2.0)).abs() < 0.5, "top = {}", top);
    }

    #[test]
    fn text_blocks_follow_the_widest_part_of_the_shape() {
        // Triangle with a fat base at the bottom and an apex on top: the
        // text block should drop into the base instead of the middle.
        let triangle = [(-10.0, -10.0), (10.0, -10.0), (0.0, 10.0)];
        let height = 2.0;
        let top = best_text_top(&triangle, height).unwrap();
        assert!(top < -5.0, "block should hug the base, top = {}", top);
        // And it still fits inside the outline.
        assert!(top >= -10.0 + TEXT_EDGE_MARGIN - 1e-3);
    }

    #[test]
    fn text_blocks_stay_centered_when_the_middle_is_usable() {
        // Trapezoid: wide at the top and narrower at the bottom, but the
        // middle rows still hold text — the block must stay vertically
        // centered instead of hugging the wide top.
        let trapezoid = [(-20.0, -20.0), (20.0, -20.0), (8.0, 20.0), (-8.0, 20.0)];
        let height = 4.0;
        let top = best_text_top(&trapezoid, height).unwrap();
        assert!(
            (top + height / 2.0).abs() < 1.0,
            "block should be centered, top = {}",
            top
        );
    }

    #[test]
    fn text_blocks_do_not_fit_in_flat_polygons() {
        let flat = [(-20.0, -1.0), (20.0, -1.0), (20.0, 1.0), (-20.0, 1.0)];
        assert_eq!(best_text_top(&flat, 6.0), None);
    }

    fn state_with_histories(capacity: usize) -> MonitorState {
        MonitorState::with_history_capacity(capacity)
    }

    #[test]
    fn elapsed_intervals_do_not_queue_up_after_a_stall() {
        let before = Instant::now();
        let after = before + Duration::from_secs(20);
        let interval = Duration::from_secs(2);
        let mut last = None;
        assert!(refresh_due(&mut last, before, interval));
        assert!(refresh_due(&mut last, after, interval));
        assert!(!refresh_due(
            &mut last,
            after + Duration::from_secs(1),
            interval
        ));
        assert!(refresh_due(&mut last, after + interval, interval));
    }

    #[test]
    fn apply_snapshot_updates_histories() {
        let mut state = state_with_histories(4);
        let mut snapshot = Snapshot::empty();
        snapshot.cpu_percent = 42.0;
        snapshot.memory_used_bytes = 8.0 * 1024.0;
        snapshot.memory_total_bytes = 16.0 * 1024.0;
        snapshot.net_rx_rate = 100.0;
        snapshot.net_tx_rate = 50.0;
        snapshot.disk_read_rate = 10.0;
        snapshot.disk_write_rate = 20.0;
        snapshot.items[MetricKind::Cpu.index()].push(cmnd_core::CellItem {
            id: "pid:1".into(),
            label: "browser".into(),
            value: 35.0,
        });
        state.apply_snapshot(snapshot.clone(), true, true);
        state.layout_dirty = false;

        snapshot.cpu_percent = 43.0;
        snapshot.memory_used_bytes += 1024.0;
        snapshot.net_rx_rate += 10.0;
        snapshot.disk_read_rate += 5.0;
        snapshot.items[MetricKind::Cpu.index()][0].value = 36.0;
        state.apply_snapshot(snapshot.clone(), true, false);

        assert!(state.has_snapshot);
        assert!(!state.layout_dirty);
        assert_eq!(state.snapshot.cpu_percent, 43.0);
        assert_eq!(state.snapshot.memory_used_bytes, 9.0 * 1024.0);
        assert_eq!(state.snapshot.net_rx_rate, 110.0);
        assert_eq!(state.snapshot.disk_read_rate, 15.0);
        assert_eq!(state.snapshot.items_for(MetricKind::Cpu)[0].value, 35.0);
        assert_eq!(state.cpu_history.as_slice(), &[42.0, 43.0]);
        assert_eq!(state.memory_history.as_slice(), &[50.0, 56.25]);
        assert_eq!(state.net_history.as_slice(), &[150.0, 160.0]);
        assert_eq!(state.disk_history.as_slice(), &[30.0, 35.0]);

        snapshot.cpu_percent = 99.0;
        state.apply_snapshot(snapshot, false, true);
        assert!(state.layout_dirty);
        assert_eq!(state.snapshot.items_for(MetricKind::Cpu)[0].value, 36.0);
        assert_eq!(state.snapshot.cpu_percent, 43.0);
        assert_eq!(state.cpu_history.as_slice(), &[42.0, 43.0]);
    }

    #[test]
    fn sync_targets_grows_new_cells_and_marks_animating() {
        let mut state = state_with_histories(4);
        let layout = vec![test_cell(60.0)];
        state.sync_targets(&layout);

        assert!(state.animating, "new cell should animate its growth");
        let anim = state.cells.get("pid:1").unwrap();
        assert_eq!(anim.r, 0.01);
        assert_eq!(anim.target_r, 60.0);
        assert_eq!(anim.shape.len(), 4);
        assert_eq!(anim.shape_radius, 60.0);
    }

    #[test]
    fn hover_animation_is_eased_and_reversible() {
        let mut state = state_with_histories(4);
        state.sync_targets(&[test_cell(60.0)]);
        {
            let anim = state.cells.get_mut("pid:1").unwrap();
            anim.x = anim.target_x;
            anim.y = anim.target_y;
            anim.r = anim.target_r;
        }
        state.hovered_cell = Some("pid:1".into());
        state.animating = true;
        state.step_animation();
        let entered = state.cells.get("pid:1").unwrap().hover;
        assert!(entered > 0.0 && entered < 1.0, "hover = {entered}");
        for _ in 0..200 {
            state.step_animation();
        }
        assert!(!state.animating);
        let settled = state.cells.get("pid:1").unwrap().hover;
        assert!((settled - 1.0).abs() < 1e-4, "hover = {settled}");

        state.hovered_cell = None;
        state.animating = true;
        state.step_animation();
        let leaving = state.cells.get("pid:1").unwrap().hover;
        assert!(leaving > 0.0 && leaving < 1.0, "hover = {leaving}");
        for _ in 0..200 {
            state.step_animation();
        }
        assert!(!state.animating);
        assert_eq!(state.cells.get("pid:1").unwrap().hover, 0.0);
    }

    #[test]
    fn step_animation_converges_and_lerps() {
        let mut state = state_with_histories(4);
        let layout = vec![test_cell(60.0)];
        state.sync_targets(&layout);
        state.step_animation();
        let anim = state.cells.get("pid:1").unwrap();
        assert!(anim.r > 0.01 && anim.r < 60.0, "r = {}", anim.r);

        for _ in 0..200 {
            state.step_animation();
        }
        assert!(!state.animating, "animation should converge");
        let anim = state.cells.get("pid:1").unwrap();
        assert!((anim.r - 60.0).abs() < ANIM_EPSILON);
        assert!(anim.x >= 100.0 - ANIM_EPSILON && anim.x <= 100.0 + ANIM_EPSILON);
    }

    #[test]
    fn dropped_cells_shrink_out_and_are_removed() {
        let mut state = state_with_histories(4);
        let layout = vec![test_cell(60.0)];
        state.sync_targets(&layout);
        for _ in 0..200 {
            state.step_animation();
        }
        assert!(state.cells.contains_key("pid:1"));

        state.sync_targets(&[]);
        assert!(state.cells.contains_key("pid:1"), "shrinks out gradually");
        for _ in 0..200 {
            state.sync_targets(&[]);
            state.step_animation();
        }
        assert!(state.cells.is_empty(), "fully removed after shrinking out");
    }

    mod gpui_tests {
        use super::*;
        use cmnd_core::{CellItem, ProcessDetails};

        fn fake_snapshot() -> Snapshot {
            let mut snapshot = Snapshot::empty();
            snapshot.cpu_percent = 23.0;
            snapshot.memory_used_bytes = 8.0 * 1024.0 * 1024.0 * 1024.0;
            snapshot.memory_total_bytes = 16.0 * 1024.0 * 1024.0 * 1024.0;
            snapshot.net_rx_rate = 1.5 * 1024.0 * 1024.0;
            snapshot.net_tx_rate = 0.25 * 1024.0 * 1024.0;
            snapshot.disk_read_rate = 10.0 * 1024.0 * 1024.0;
            snapshot.disk_write_rate = 2.0 * 1024.0 * 1024.0;
            snapshot.disk_used_percent = 64.0;
            snapshot.items[MetricKind::Cpu.index()] = vec![
                CellItem {
                    id: "pid:1".into(),
                    label: "browser".into(),
                    value: 35.0,
                },
                CellItem {
                    id: "pid:2".into(),
                    label: "editor".into(),
                    value: 18.0,
                },
                CellItem {
                    id: "pid:3".into(),
                    label: "music".into(),
                    value: 6.0,
                },
                CellItem {
                    id: "pid:4".into(),
                    label: "daemon".into(),
                    value: 2.0,
                },
            ];
            snapshot.items[MetricKind::Memory.index()] = vec![CellItem {
                id: "pid:5".into(),
                label: "vm".into(),
                value: 4.0 * 1024.0 * 1024.0 * 1024.0,
            }];
            snapshot.items[MetricKind::Network.index()] = vec![CellItem {
                id: "en0".into(),
                label: "en0".into(),
                value: 1.7 * 1024.0 * 1024.0,
            }];
            snapshot.items[MetricKind::Disk.index()] = vec![CellItem {
                id: "pid:6".into(),
                label: "indexer".into(),
                value: 11.0 * 1024.0 * 1024.0,
            }];
            snapshot.processes.insert(
                "pid:1".into(),
                ProcessDetails {
                    id: "pid:1".into(),
                    pid: 1,
                    name: "browser".into(),
                    executable: Some("/Applications/Browser.app/Contents/MacOS/browser".into()),
                    command: "/Applications/Browser.app/Contents/MacOS/browser --profile default"
                        .into(),
                    working_directory: Some("/Users/alice".into()),
                    parent_pid: Some(1),
                    parent_name: Some("launchd".into()),
                    user: Some("alice".into()),
                    status: "Run".into(),
                    start_time: 1_700_000_000,
                    run_time: 3600,
                    cpu_percent: 35.0,
                    cpu_time_ms: 98_000,
                    memory_bytes: 4 * 1024 * 1024 * 1024,
                    virtual_memory_bytes: 8 * 1024 * 1024 * 1024,
                    disk_read_rate: 2.0 * 1024.0 * 1024.0,
                    disk_write_rate: 1024.0 * 1024.0,
                    disk_total_read_bytes: 64 * 1024 * 1024,
                    disk_total_written_bytes: 32 * 1024 * 1024,
                    tasks: Some(12),
                },
            );
            snapshot
        }

        #[gpui::test]
        async fn hovering_a_cell_shows_and_moves_its_tooltip(cx: &mut gpui::TestAppContext) {
            let clock = cx.background_executor.clone();
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.apply_snapshot(fake_snapshot(), true, true);
                    cx.notify();
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    for anim in state.cells.values_mut() {
                        anim.x = anim.target_x;
                        anim.y = anim.target_y;
                        anim.r = anim.target_r;
                    }
                    cx.notify();
                });
            });
            cx.run_until_parked();

            let area = cx.debug_bounds("cell-area").unwrap();
            let (id, x, y, offset) = state.read_with(&cx, |state, _| {
                let (id, anim) = state
                    .cells
                    .iter()
                    .max_by(|left, right| left.1.target_r.total_cmp(&right.1.target_r))
                    .unwrap();
                (id.clone(), anim.x, anim.y, state.layout_offset)
            });
            let first = area.origin + point(px(x), px(y + offset));
            cx.simulate_mouse_move(first, None, gpui::Modifiers::none());
            assert!(
                state.read_with(&cx, |state, _| state.hovered_cell.as_deref()
                    == Some(id.as_str())),
                "cell was not hit-tested at {first:?}"
            );
            assert!(cx.debug_bounds("cell-tooltip").is_none());
            clock.advance_clock(Duration::from_millis(299));
            cx.run_until_parked();
            assert!(cx.debug_bounds("cell-tooltip").is_none());
            clock.advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
            let first_tooltip = cx.debug_bounds("cell-tooltip").unwrap();

            let second = first + point(px(6.0), px(4.0));
            cx.simulate_mouse_move(second, None, gpui::Modifiers::none());
            let second_tooltip = cx.debug_bounds("cell-tooltip").unwrap();
            assert_ne!(
                first_tooltip.origin, second_tooltip.origin,
                "tooltip did not follow"
            );

            let empty = area.origin + point(px(2.0), px(2.0));
            cx.simulate_mouse_move(empty, None, gpui::Modifiers::none());
            assert!(state.read_with(&cx, |state, _| state.hovered_cell.is_none()));
            assert!(cx.debug_bounds("cell-tooltip").is_none());
        }

        #[gpui::test]
        async fn clicking_a_cell_opens_details_and_back_returns_without_killing(
            cx: &mut gpui::TestAppContext,
        ) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.apply_snapshot(fake_snapshot(), true, true);
                    cx.notify();
                });
            });
            cx.run_until_parked();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    for anim in state.cells.values_mut() {
                        anim.x = anim.target_x;
                        anim.y = anim.target_y;
                        anim.r = anim.target_r;
                    }
                    cx.notify();
                });
            });
            cx.run_until_parked();

            let area = cx.debug_bounds("cell-area").unwrap();
            let (id, x, y, offset) = state.read_with(&cx, |state, _| {
                let (id, anim) = state
                    .cells
                    .iter()
                    .max_by(|left, right| left.1.target_r.total_cmp(&right.1.target_r))
                    .unwrap();
                (id.clone(), anim.x, anim.y, state.layout_offset)
            });
            let center = area.origin + point(px(x), px(y + offset));
            cx.simulate_click(center, gpui::Modifiers::none());
            assert_eq!(
                state.read_with(&cx, |state, _| state
                    .focus
                    .as_ref()
                    .map(|focus| focus.id.clone())),
                Some(id.clone())
            );
            assert!(state.read_with(&cx, |state, _| {
                state.focus.as_ref().is_some_and(|focus| !focus.closing)
            }));

            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    if let Some(focus) = state.focus.as_mut() {
                        focus.progress = 1.0;
                    }
                    state.animating = false;
                    cx.notify();
                });
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("focus-panel").is_some());
            assert!(cx.debug_bounds("focus-details").is_some());

            let back = cx.debug_bounds("focus-back").unwrap().center();
            cx.simulate_click(back, gpui::Modifiers::none());
            assert!(state.read_with(&cx, |state, _| {
                state.focus.as_ref().is_some_and(|focus| focus.closing)
            }));
            assert!(state.read_with(&cx, |state, _| { state.snapshot.process(&id).is_some() }));
            // The detail panel hides immediately; the cell itself animates back.
            assert!(cx.debug_bounds("focus-panel").is_none());
        }

        #[cfg(unix)]
        #[gpui::test]
        async fn end_process_button_terminates_the_focused_child(cx: &mut gpui::TestAppContext) {
            let mut child = std::process::Command::new("sleep")
                .arg("60")
                .spawn()
                .unwrap();
            let id = format!("pid:{}", child.id());
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.has_snapshot = true;
                    state.focus = Some(FocusCell {
                        id: id.clone(),
                        label: "sleep".into(),
                        target_points: vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)],
                        target_angles: vec![-2.356, -0.785, 0.785, 2.356],
                        seed: 0.0,
                        icon: None,
                        gray_tone: 1.0,
                        progress: 1.0,
                        closing: false,
                        killed: false,
                        error: None,
                    });
                    cx.notify();
                });
            });
            cx.run_until_parked();
            let kill = cx.debug_bounds("focus-kill").unwrap().center();
            cx.simulate_click(kill, gpui::Modifiers::none());
            assert!(state.read_with(&cx, |state, _| {
                state.focus.as_ref().is_some_and(|focus| focus.closing)
            }));
            std::thread::sleep(Duration::from_millis(100));
            match child.try_wait().unwrap() {
                Some(status) => assert!(!status.success()),
                None => {
                    let _ = child.kill();
                    panic!("process was not ended");
                }
            }
        }

        #[gpui::test]
        async fn usage_scaling_reserves_the_top_of_the_cell_area(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.apply_snapshot(fake_snapshot(), true, true);
                    cx.notify();
                });
            });
            cx.run_until_parked();
            let (baseline_area, baseline_offset) =
                state.read_with(&cx, |state, _| (state.layout_area, state.layout_offset));
            assert_eq!(baseline_offset, 0.0, "off by default -> full area");

            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.settings_action(SettingsAction::SetScaleToUsage(true), window, cx)
                });
            });
            cx.run_until_parked();
            let (area, offset, usage) = state.read_with(&cx, |state, _| {
                (
                    state.layout_area,
                    state.layout_offset,
                    state.cell_usage[state.metric.index()],
                )
            });
            assert!(usage > 0.0 && usage < 1.0, "usage = {usage}");
            assert!(area.0 == baseline_area.0);
            assert!(
                (area.1 - baseline_area.1 * usage).abs() < 1.0,
                "area {area:?}, baseline {baseline_area:?}, usage {usage}"
            );
            assert!(
                (offset - (baseline_area.1 - area.1)).abs() < 1.0,
                "offset {offset}, area {area:?}, baseline {baseline_area:?}"
            );
        }

        /// Shapes a line with the default font and checks it gets nonzero
        /// width — guards against silent font-resolution failure.
        #[gpui::test]
        async fn default_font_shapes_nonempty_text(cx: &mut gpui::TestAppContext) {
            use gpui::Font;
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, _cx| {
                let line = window.text_system().shape_line(
                    "Hello gpui".into(),
                    px(16.0),
                    &[TextRun {
                        len: 10,
                        font: Font::default(),
                        color: rgb(0).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    }],
                    None,
                );
                assert!(line.width > px(0.0), "shaped width = {:?}", line.width);
            });
        }

        #[gpui::test]
        async fn card_samples_arrive_each_second_without_updating_cells(
            cx: &mut gpui::TestAppContext,
        ) {
            let clock = cx.background_executor.clone();
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.run_until_parked();
            clock.advance_clock(FIRST_REFRESH_DELAY);
            cx.run_until_parked();
            cx.update(|_, cx| {
                state.update(cx, |state, _| {
                    assert!(state.has_snapshot);
                    state.snapshot.items[MetricKind::Network.index()].push(CellItem {
                        id: "test:cell-refresh-sentinel".into(),
                        label: "test".into(),
                        value: 1.0,
                    });
                });
            });
            let check_tick = |cx: &gpui::VisualTestContext, samples, retained| {
                state.read_with(cx, |state, _| {
                    for metric in METRIC_KINDS {
                        assert_eq!(state.history_for(metric).len(), samples);
                    }
                    assert_eq!(
                        state
                            .snapshot
                            .items_for(MetricKind::Network)
                            .iter()
                            .any(|item| item.id == "test:cell-refresh-sentinel"),
                        retained
                    );
                });
            };
            for seconds in 1..=5 {
                clock.advance_clock(Duration::from_millis(999));
                cx.run_until_parked();
                check_tick(&cx, seconds, true);
                clock.advance_clock(Duration::from_millis(1));
                cx.run_until_parked();
                check_tick(&cx, seconds + 1, seconds < 5);
            }
        }

        #[gpui::test]
        async fn independent_refresh_intervals_use_new_settings_on_the_next_tick(
            cx: &mut gpui::TestAppContext,
        ) {
            let clock = cx.background_executor.clone();
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.settings_action(SettingsAction::Set(Area::Cards, 2), window, cx)
                });
            });
            cx.run_until_parked();
            clock.advance_clock(FIRST_REFRESH_DELAY);
            cx.run_until_parked();
            let mark_cells = |cx: &mut gpui::VisualTestContext| {
                cx.update(|_, cx| {
                    state.update(cx, |state, _| {
                        state.snapshot.items[MetricKind::Network.index()].push(CellItem {
                            id: "test:cadence-marker".into(),
                            label: "test".into(),
                            value: 1.0,
                        });
                    })
                });
            };
            let check = |cx: &gpui::VisualTestContext, count, marker_remains| {
                state.read_with(cx, |state, _| {
                    assert!(state.has_snapshot);
                    for metric in METRIC_KINDS {
                        assert_eq!(state.history_for(metric).len(), count);
                    }
                    assert_eq!(
                        state
                            .snapshot
                            .items_for(MetricKind::Network)
                            .iter()
                            .any(|item| item.id == "test:cadence-marker"),
                        marker_remains
                    );
                });
            };
            mark_cells(&mut cx);
            for second in 1..=5 {
                clock.advance_clock(SAMPLE_INTERVAL);
                cx.run_until_parked();
                check(&cx, 1 + second / 2, second < 5);
            }
            mark_cells(&mut cx);
            clock.advance_clock(SAMPLE_INTERVAL);
            cx.run_until_parked();
            check(&cx, 4, true);
            cx.update(|window, cx| {
                state.update(cx, |state, cx| {
                    state.settings_action(SettingsAction::Set(Area::Cells, 1), window, cx)
                });
            });
            clock.advance_clock(SAMPLE_INTERVAL);
            cx.run_until_parked();
            check(&cx, 4, false);
        }

        #[gpui::test]
        async fn update_badge_opens_the_release_page(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|_| MonitorState::with_history_capacity(4))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.simulate_resize(size(px(960.), px(660.)));
            cx.update(|_, cx| {
                state.update(cx, |state, cx| {
                    state.update = Some(UpdateInfo {
                        version: "9.9.9".into(),
                        url: "https://github.com/xopenbeta/CMND/releases/tag/v9.9.9".into(),
                    });
                    cx.notify();
                });
            });
            cx.run_until_parked();
            assert!(cx.debug_bounds("version-label").is_some());
            let tag = cx.debug_bounds("update-tag").expect("update tag").center();
            cx.simulate_click(tag, gpui::Modifiers::none());
            cx.run_until_parked();
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta/CMND/releases/tag/v9.9.9")
            );
        }

        #[cfg(debug_assertions)]
        #[gpui::test]
        async fn settings_can_be_used_and_dismissed_without_clicking_through(
            cx: &mut gpui::TestAppContext,
        ) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|_| MonitorState::with_history_capacity(4))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();
            cx.simulate_resize(size(px(960.), px(660.)));
            cx.run_until_parked();
            let check_footer = |cx: &mut gpui::VisualTestContext, height| {
                let footer = cx.debug_bounds("monitor-footer").unwrap();
                assert_eq!(footer.size.height, px(FOOTER_HEIGHT));
                assert_eq!(footer.bottom(), px(height - ROOT_BOTTOM_PADDING));
                for id in ["settings-open", "feedback", "version-label"] {
                    let button = cx.debug_bounds(id).unwrap();
                    assert!(
                        button.top() >= footer.top() && button.bottom() <= footer.bottom(),
                        "{id} {button:?} does not fit in {footer:?}"
                    );
                }
            };
            check_footer(&mut cx, 660.);
            let click = |cx: &mut gpui::VisualTestContext, id| {
                let position = cx
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id}"))
                    .center();
                cx.simulate_click(position, gpui::Modifiers::none());
                cx.run_until_parked();
            };
            let scroll = |cx: &mut gpui::VisualTestContext, delta_y| {
                let content = cx.debug_bounds("settings-content").unwrap().center();
                cx.simulate_event(gpui::ScrollEvent {
                    position: content,
                    delta: gpui::ScrollDelta::Pixels(point(px(0.), px(delta_y))),
                    modifiers: gpui::Modifiers::none(),
                    touch_phase: gpui::TouchPhase::Moved,
                    source: gpui::ScrollSource::Pointer,
                });
                cx.run_until_parked();
            };
            click(&mut cx, "feedback");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta/CMND/issues")
            );
            click(&mut cx, "settings-open");
            assert!(cx.debug_bounds("settings-basic-page").is_some());
            click(&mut cx, "settings-style-cells");
            state.read_with(&cx, |state, _| {
                assert_eq!(state.preferences.cell_style(), CellStyle::Cells);
            });
            click(&mut cx, "settings-style-default");
            state.read_with(&cx, |state, _| {
                assert_eq!(state.preferences.cell_style(), CellStyle::Default);
            });
            assert!(!state.read_with(&cx, |state, _| state.preferences.gray_cells()));
            click(&mut cx, "settings-gray-toggle");
            assert!(state.read_with(&cx, |state, _| state.preferences.gray_cells()));
            click(&mut cx, "settings-gray-toggle");
            assert!(!state.read_with(&cx, |state, _| state.preferences.gray_cells()));
            assert!(!state.read_with(&cx, |state, _| state.preferences.scale_to_usage()));
            click(&mut cx, "settings-usage-toggle");
            assert!(state.read_with(&cx, |state, _| state.preferences.scale_to_usage()));
            click(&mut cx, "settings-usage-toggle");
            assert!(!state.read_with(&cx, |state, _| state.preferences.scale_to_usage()));
            let platform_default = cfg!(target_os = "windows");
            assert_eq!(
                state.read_with(&cx, |state, _| state.preferences.gray_background()),
                platform_default
            );
            click(&mut cx, "settings-background-toggle");
            assert_eq!(
                state.read_with(&cx, |state, _| state.preferences.gray_background()),
                !platform_default
            );
            click(&mut cx, "settings-background-toggle");
            assert_eq!(
                state.read_with(&cx, |state, _| state.preferences.gray_background()),
                platform_default
            );
            click(&mut cx, "settings-Cells-2");
            click(&mut cx, "settings-Cards-10");
            state.read_with(&cx, |state, _| {
                assert_eq!(
                    state.preferences.interval(Area::Cells),
                    Duration::from_secs(2)
                );
                assert_eq!(
                    state.preferences.interval(Area::Cards),
                    Duration::from_secs(10)
                );
            });
            assert!(!state.read_with(&cx, |state, _| state.preferences.kill_entire_app()));
            scroll(&mut cx, -160.0);
            click(&mut cx, "settings-kill-app-toggle");
            assert!(state.read_with(&cx, |state, _| state.preferences.kill_entire_app()));
            click(&mut cx, "settings-kill-app-toggle");
            assert!(!state.read_with(&cx, |state, _| state.preferences.kill_entire_app()));
            click(&mut cx, "settings-about");
            assert!(cx.debug_bounds("settings-about-page").is_some());
            scroll(&mut cx, -140.0);
            assert!(cx.debug_bounds("settings-contact-qq").is_some());
            click(&mut cx, "settings-contact-discord");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://discord.gg/XKchdy9vh8")
            );
            click(&mut cx, "settings-author-link");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta")
            );
            scroll(&mut cx, -220.0);
            click(&mut cx, "settings-project-tidereader");
            assert_eq!(cx.opened_url().as_deref(), Some("https://tidereader.com"));
            click(&mut cx, "settings-project-envis");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta/envis-app")
            );
            click(&mut cx, "settings-project-marcdown");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta/marc-down")
            );
            click(&mut cx, "settings-project-daji");
            assert_eq!(
                cx.opened_url().as_deref(),
                Some("https://github.com/xopenbeta/daji-app")
            );
            click(&mut cx, "settings-basic");
            assert!(cx.debug_bounds("settings-basic-page").is_some());
            cx.simulate_keystrokes("escape");
            assert!(cx.debug_bounds("settings-panel").is_none());
            click(&mut cx, "settings-open");
            let disk_card = point(px(885.), px(560.));
            cx.simulate_click(disk_card, gpui::Modifiers::none());
            cx.run_until_parked();
            assert!(cx.debug_bounds("settings-panel").is_none());
            assert_eq!(
                state.read_with(&cx, |state, _| state.metric),
                MetricKind::Cpu
            );
            cx.simulate_click(disk_card, gpui::Modifiers::none());
            assert_eq!(
                state.read_with(&cx, |state, _| state.metric),
                MetricKind::Disk
            );
            click(&mut cx, "settings-open");
            cx.simulate_resize(size(px(430.), px(350.)));
            cx.run_until_parked();
            let bounds = cx.debug_bounds("settings-panel").unwrap();
            assert!(bounds.left() >= px(0.) && bounds.right() <= px(430.));
            assert!(bounds.top() >= px(0.) && bounds.bottom() <= px(350.));
            click(&mut cx, "settings-close");
            assert!(cx.debug_bounds("settings-panel").is_none());
            check_footer(&mut cx, 350.);
        }

        /// Opens a real window via the test platform, feeds a snapshot, and
        /// redraws for every metric. Drawing must not panic.
        #[gpui::test]
        async fn renders_window_for_every_metric(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            let state = window.root(&mut cx).unwrap();

            for metric in METRIC_KINDS {
                cx.update(|_window, cx| {
                    state.update(cx, |state, cx| {
                        state.apply_snapshot(fake_snapshot(), true, true);
                        state.metric = metric;
                        cx.notify();
                    });
                });
                let (applied, has_snapshot) =
                    state.read_with(&cx, |state, _| (state.metric, state.has_snapshot));
                assert_eq!(applied, metric);
                assert!(has_snapshot, "snapshot applied for {:?}", metric);
            }
        }

        #[gpui::test]
        async fn process_icons_take_priority_in_narrow_cells(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, _cx| {
                let wide = [(-80.0, -45.0), (80.0, -45.0), (80.0, 45.0), (-80.0, 45.0)];
                let full =
                    layout_cell_content(window, &wide, "Web Browser", Some("9%"), 48.0, true, true);
                assert!(full.icon.is_some());
                assert_eq!(full.rows.len(), 2);
                assert_eq!(full.rows[0].text, "Web Browser");
                assert!(full.rows[1].is_value);

                let narrow = [(-17.0, -26.0), (17.0, -26.0), (17.0, 26.0), (-17.0, 26.0)];
                let reduced = layout_cell_content(
                    window,
                    &narrow,
                    "Web Browser",
                    Some("9%"),
                    26.0,
                    true,
                    true,
                );
                assert_eq!(reduced.icon.unwrap().center(), point(px(0.0), px(0.0)));
                assert!(reduced.rows.is_empty());

                let fallback =
                    layout_cell_content(window, &narrow, "Web Browser", None, 20.0, true, false);
                assert!(fallback.icon.is_some());
                let interface =
                    layout_cell_content(window, &narrow, "en0", None, 20.0, false, false);
                assert!(interface.icon.is_none());
            });
        }

        /// Wrapping must respect per-line width budgets, wrap multi-word
        /// labels onto several lines, and never exceed the line count.
        #[gpui::test]
        async fn wraps_labels_within_line_widths(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, _cx| {
                let lines = wrap_text(
                    window,
                    "Google Chrome Helper Renderer",
                    LABEL_FONT_SIZE,
                    FontWeight::SEMIBOLD,
                    3,
                    |_| 64.0,
                );
                assert!(lines.len() >= 2, "should wrap: {:?}", lines);
                assert!(lines.len() <= 3);
                for line in &lines {
                    assert!(
                        measure_text(window, line, LABEL_FONT_SIZE, FontWeight::SEMIBOLD) <= 64.0,
                        "{:?} exceeds its width budget",
                        line
                    );
                }
            });
        }

        /// A single unbreakable word too long for the budget is hard-broken
        /// across lines, and the last line ends with an ellipsis.
        #[gpui::test]
        async fn hard_breaks_and_ellipsizes_long_words(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, _cx| {
                let long_word = "WebContent".repeat(12);
                let lines = wrap_text(
                    window,
                    &long_word,
                    LABEL_FONT_SIZE,
                    FontWeight::SEMIBOLD,
                    2,
                    |_| 60.0,
                );
                assert!(!lines.is_empty());
                assert!(lines.len() <= 2);
                for line in &lines {
                    assert!(
                        measure_text(window, line, LABEL_FONT_SIZE, FontWeight::SEMIBOLD) <= 60.0,
                        "{:?} exceeds its width budget",
                        line
                    );
                }
                assert!(
                    lines.last().unwrap().ends_with('…'),
                    "truncated tail should be visible: {:?}",
                    lines
                );
            });
        }

        /// Short labels that fit stay on a single unmodified line.
        #[gpui::test]
        async fn short_labels_stay_on_one_line(cx: &mut gpui::TestAppContext) {
            let window = cx
                .update(|cx| {
                    cx.open_window(Default::default(), |_, cx| {
                        cx.new(|cx| MonitorState::new(None, cx))
                    })
                })
                .await
                .unwrap();
            let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
            cx.update(|window, _cx| {
                let lines = wrap_text(
                    window,
                    "en0",
                    LABEL_FONT_SIZE,
                    FontWeight::SEMIBOLD,
                    4,
                    |_| 200.0,
                );
                assert_eq!(lines, vec!["en0".to_string()]);
            });
        }
    }
}
