//! Adaptive layout helpers: width classes, the list/detail two-pane
//! container, and grid column counts.
//!
//! Omarchy tiles windows, so the app gets whatever width the compositor
//! hands it. The class is derived from the window width every frame (no
//! stored state), so resizing never "jumps".

// Phase 3A ships the API ahead of its callers; remove once every screen adopts it.

use egui::{vec2, Context, Id, RichText, Sense, Ui, UiBuilder};

use super::kit;
use crate::theme::{self, palette};

/// Window width below which the app is `Compact`.
pub const COMPACT_MAX: f32 = 700.0;
/// Window width from which the app is `Wide`.
pub const WIDE_MIN: f32 = 1100.0;

const LIST_MIN_WIDTH: f32 = 240.0;
const LIST_DEFAULT_FRACTION: f32 = 0.4;
const LIST_MAX_FRACTION: f32 = 0.6;

/// How much horizontal room the window has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WidthClass {
    /// Under 700 pt: icon-rail sidebar, one pane at a time.
    Compact,
    /// 700 to 1100 pt: icon rail, list and detail side by side.
    Medium,
    /// 1100 pt and up: full layout.
    Wide,
}

impl WidthClass {
    /// Classifies a window width in points.
    pub fn from_width(width: f32) -> Self {
        if width < COMPACT_MAX {
            WidthClass::Compact
        } else if width < WIDE_MIN {
            WidthClass::Medium
        } else {
            WidthClass::Wide
        }
    }
}

/// The current window's width class (from the viewport's screen rect).
pub fn width_class(ctx: &Context) -> WidthClass {
    WidthClass::from_width(ctx.screen_rect().width())
}

/// Which pane of a list/detail screen is active. Default: the list.
///
/// Keep one per screen (in its state struct). In Compact it decides which
/// pane is shown; in Medium/Wide it only decides which pane's cursor row
/// gets the accent bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PaneState {
    pub detail_active: bool,
}

impl PaneState {
    /// `ListKey::Open`: move focus into the detail pane.
    pub fn open(&mut self) {
        self.detail_active = true;
    }
    /// `ListKey::Back`: focus returns to the list.
    pub fn back(&mut self) {
        self.detail_active = false;
    }
}

/// List + detail container.
///
/// * Medium/Wide: a resizable left `SidePanel` (default 40% of the available
///   width, clamped to 240 pt .. 60%) holding the list, and the detail in the
///   remaining area. Both closures run every frame.
/// * Compact: only the active pane runs. The detail pane gets a back row
///   (chevron button) that clears `state.detail_active`.
///
/// The closures get `active`: whether that pane currently owns the keyboard
/// cursor (draw its cursor row with the accent bar when true, with the muted
/// bar otherwise; see `kit::select_row_active`). `has_detail` says whether
/// there is anything to show in the detail pane; when false, Compact always
/// shows the list.
///
/// The list closure runs in a child `Ui` whose rect is fixed to the panel's
/// width and clipped, so content can never feed back into the panel width.
/// Still, use a `ScrollArea` with `auto_shrink([false, false])` inside, and
/// truncate rather than wrap row text.
/// `detail_title` is shown next to the back button in Compact (e.g. the
/// selected show's name); it's ignored in Medium/Wide.
pub fn two_pane_titled(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    state: &mut PaneState,
    has_detail: bool,
    detail_title: Option<&str>,
    list: impl FnOnce(&mut Ui, bool),
    detail: impl FnOnce(&mut Ui, bool),
) {
    let id = Id::new(id);
    let detail_active = state.detail_active && has_detail;
    if !has_detail {
        state.detail_active = false;
    }
    match width_class(ui.ctx()) {
        WidthClass::Compact => {
            if detail_active {
                back_row(ui, state, detail_title);
                detail(ui, true);
            } else {
                list(ui, true);
            }
        }
        WidthClass::Medium | WidthClass::Wide => {
            let avail = ui.available_width();
            let (min, max, default) = list_width_range(avail);
            egui::SidePanel::left(id)
                .resizable(true)
                .default_width(default)
                .width_range(min..=max)
                .frame(egui::Frame::none().fill(palette().surface))
                .show_inside(ui, |ui| {
                    // Fix the list to the panel rect: `SidePanel` stores the
                    // width of whatever its ui used as next frame's width, so
                    // anything that overflows would otherwise ratchet it.
                    let rect = ui.available_rect_before_wrap();
                    let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
                    child.set_clip_rect(rect.intersect(ui.clip_rect()));
                    list(&mut child, !detail_active);
                    ui.allocate_rect(rect, Sense::hover());
                });
            detail(ui, detail_active);
        }
    }
}

/// A fixed-width category list beside its page: like [`two_pane_titled`], but
/// the list doesn't resize, since its rows are short, known labels. In
/// Compact only the active pane runs. Both closures borrow `data` in turn.
#[allow(clippy::too_many_arguments)]
pub fn two_pane_nav<T>(
    ui: &mut Ui,
    id: impl std::hash::Hash,
    state: &mut PaneState,
    nav_width: f32,
    detail_title: &str,
    data: &mut T,
    list: impl FnOnce(&mut Ui, bool, &mut T),
    detail: impl FnOnce(&mut Ui, &mut T),
) {
    if width_class(ui.ctx()) == WidthClass::Compact {
        if state.detail_active {
            back_row(ui, state, Some(detail_title));
            detail(ui, data);
        } else {
            list(ui, true, data);
        }
        return;
    }
    let active = !state.detail_active;
    egui::SidePanel::left(Id::new(id))
        .resizable(false)
        .exact_width(nav_width)
        .frame(egui::Frame::none().fill(palette().surface))
        .show_inside(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
            child.set_clip_rect(rect.intersect(ui.clip_rect()));
            list(&mut child, active, data);
            ui.allocate_rect(rect, Sense::hover());
        });
    detail(ui, data);
}

/// Returns `(min, max, default)` list-pane widths for `avail` points.
fn list_width_range(avail: f32) -> (f32, f32, f32) {
    let max = (avail * LIST_MAX_FRACTION).max(LIST_MIN_WIDTH);
    let default = (avail * LIST_DEFAULT_FRACTION).clamp(LIST_MIN_WIDTH, max);
    (LIST_MIN_WIDTH, max, default)
}

/// Compact detail pane header: back chevron, optional title, 1px rule.
fn back_row(ui: &mut Ui, state: &mut PaneState, title: Option<&str>) {
    let p = palette();
    ui.horizontal(|ui| {
        ui.set_min_height(32.0);
        if kit::icon_button(ui, kit::icon::CHEVRON_LEFT, "Back").clicked() {
            state.back();
        }
        if let Some(t) = title {
            ui.add(
                egui::Label::new(RichText::new(t).font(theme::bold(15.0)).color(p.fg)).truncate(),
            );
        }
    });
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.border);
    ui.add_space(6.0);
}

/// Number of grid columns (at least 1) so cards are at least
/// `min_card_width` wide. Pair with `available_width / n` for the card width.
pub fn grid_columns(available_width: f32, min_card_width: f32) -> usize {
    if !(available_width.is_finite() && min_card_width.is_finite()) || min_card_width <= 0.0 {
        return 1;
    }
    ((available_width / min_card_width).floor() as usize).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn width_thresholds() {
        assert_eq!(WidthClass::from_width(0.0), WidthClass::Compact);
        assert_eq!(WidthClass::from_width(465.0), WidthClass::Compact);
        assert_eq!(WidthClass::from_width(699.9), WidthClass::Compact);
        assert_eq!(WidthClass::from_width(700.0), WidthClass::Medium);
        assert_eq!(WidthClass::from_width(1099.9), WidthClass::Medium);
        assert_eq!(WidthClass::from_width(1100.0), WidthClass::Wide);
        assert_eq!(WidthClass::from_width(2560.0), WidthClass::Wide);
    }

    #[test]
    fn classes_are_ordered() {
        assert!(WidthClass::Compact < WidthClass::Medium);
        assert!(WidthClass::Medium < WidthClass::Wide);
    }

    #[test]
    fn grid_columns_basics() {
        assert_eq!(grid_columns(0.0, 200.0), 1);
        assert_eq!(grid_columns(150.0, 200.0), 1);
        assert_eq!(grid_columns(200.0, 200.0), 1);
        assert_eq!(grid_columns(399.0, 200.0), 1);
        assert_eq!(grid_columns(400.0, 200.0), 2);
        assert_eq!(grid_columns(1000.0, 200.0), 5);
    }

    #[test]
    fn grid_columns_degenerate_inputs() {
        assert_eq!(grid_columns(500.0, 0.0), 1);
        assert_eq!(grid_columns(500.0, -5.0), 1);
        assert_eq!(grid_columns(f32::NAN, 100.0), 1);
        assert_eq!(grid_columns(f32::INFINITY, 100.0), 1);
        assert_eq!(grid_columns(-50.0, 100.0), 1);
    }

    #[test]
    fn list_width_is_clamped() {
        // Plenty of room: 40% default, 60% max.
        let (min, max, def) = list_width_range(1000.0);
        assert_eq!((min, max, def), (240.0, 600.0, 400.0));
        // Narrow: default floors at the minimum, max never below it.
        let (min, max, def) = list_width_range(500.0);
        assert_eq!(min, 240.0);
        assert_eq!(max, 300.0);
        assert_eq!(def, 240.0);
        let (min, max, def) = list_width_range(100.0);
        assert!(min <= def && def <= max);
    }

    #[test]
    fn pane_state_open_back() {
        let mut s = PaneState::default();
        assert!(!s.detail_active);
        s.open();
        assert!(s.detail_active);
        s.back();
        assert!(!s.detail_active);
    }
}
