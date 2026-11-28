//! Small shared widgets and icon glyphs for the Omarchy-style UI. Everything
//! reads colors and radii from `theme::palette()`, so screens never hardcode
//! them.

use egui::{
    pos2, vec2, Align, Align2, Color32, FontId, Layout, Margin, Painter, Rect, Response, RichText,
    Sense, Stroke, TextStyle, Ui, WidgetInfo, WidgetType,
};

use super::layout;
use super::SortOrder;
use crate::theme::{self, palette};

/// Material Design Icons from the Nerd Font (nf-md-*). A catalog: not every
/// glyph has a caller yet, and keeping the set together is the point.
#[allow(dead_code)]
pub mod icon {
    pub const PLAY: &str = "\u{F040A}"; // nf-md-play
    pub const PAUSE: &str = "\u{F03E4}"; // nf-md-pause
                                         // Plain rewind/fast-forward rather than the numbered variants: the skip
                                         // intervals are user-configurable, and the player prints the seconds
                                         // beside the glyph, so a baked-in "10"/"30" would contradict it.
    pub const SKIP_BACK: &str = "\u{F045F}"; // nf-md-rewind
    pub const SKIP_FORWARD: &str = "\u{F0211}"; // nf-md-fast_forward
    pub const CLOSE: &str = "\u{F0156}"; // nf-md-close
    pub const FULLSCREEN: &str = "\u{F0293}"; // nf-md-fullscreen
    pub const FULLSCREEN_EXIT: &str = "\u{F0294}"; // nf-md-fullscreen_exit
    pub const PIP: &str = "\u{F0E59}"; // nf-md-picture_in_picture_bottom_right
    pub const DOCK: &str = "\u{F05B0}"; // nf-md-window_restore
    pub const CAPTIONS: &str = "\u{F0A16}"; // nf-md-subtitles
    pub const SPEED: &str = "\u{F04C5}"; // nf-md-speedometer
    pub const SKIP_ADS: &str = "\u{F04AD}"; // nf-md-skip_next
    pub const MORE: &str = "\u{F01D9}"; // nf-md-dots_vertical
    pub const RECENT: &str = "\u{F02DA}"; // nf-md-history
    pub const LIVE: &str = "\u{F043B}"; // nf-md-access_point
    pub const TV: &str = "\u{F0502}"; // nf-md-television
    pub const MOVIE: &str = "\u{F0FCE}"; // nf-md-movie_open
    pub const VIDEO: &str = "\u{F0567}"; // nf-md-video
    pub const COLLECTION: &str = "\u{F0411}"; // nf-md-playlist_play
    pub const DOWNLOAD: &str = "\u{F01DA}"; // nf-md-download
    pub const SEARCH: &str = "\u{F0349}"; // nf-md-magnify
    pub const SETTINGS: &str = "\u{F0493}"; // nf-md-cog
    pub const MENU: &str = "\u{F035C}"; // nf-md-menu
    pub const COLLAPSE: &str = "\u{F0141}"; // nf-md-chevron_left
    pub const SORT_ASC: &str = "\u{F04BD}"; // nf-md-sort_ascending
    pub const SORT_DESC: &str = "\u{F04BC}"; // nf-md-sort_descending
    pub const CHECK: &str = "\u{F012C}"; // nf-md-check
    pub const WATCHED: &str = "\u{F05E0}"; // nf-md-check_circle
    pub const UNWATCHED: &str = "\u{F0766}"; // nf-md-circle_outline
    pub const TRASH: &str = "\u{F0A7A}"; // nf-md-trash_can_outline
    pub const STAR: &str = "\u{F04CE}"; // nf-md-star
    pub const STAR_OUTLINE: &str = "\u{F04D2}"; // nf-md-star_outline
    pub const CALENDAR: &str = "\u{F00ED}"; // nf-md-calendar
    pub const GUIDE: &str = "\u{F00F0}"; // nf-md-calendar_clock
    pub const INFO: &str = "\u{F02FC}"; // nf-md-information
    pub const WARNING: &str = "\u{F0026}"; // nf-md-alert
    pub const ERROR: &str = "\u{F0028}"; // nf-md-alert_circle
    pub const REFRESH: &str = "\u{F0450}"; // nf-md-refresh
    pub const SERVER: &str = "\u{F048B}"; // nf-md-server
    pub const CHEVRON_LEFT: &str = "\u{F0141}"; // nf-md-chevron_left
    pub const CHEVRON_RIGHT: &str = "\u{F0142}"; // nf-md-chevron_right
    pub const CHEVRON_DOWN: &str = "\u{F0140}"; // nf-md-chevron_down
    pub const PLUS: &str = "\u{F0415}"; // nf-md-plus
    pub const KEYBOARD: &str = "\u{F030C}"; // nf-md-keyboard
    pub const FOLDER: &str = "\u{F024B}"; // nf-md-folder
    pub const EYE: &str = "\u{F0208}"; // nf-md-eye
    pub const EYE_OFF: &str = "\u{F0209}"; // nf-md-eye_off
    pub const PIN: &str = "\u{F0403}"; // nf-md-pin
    pub const PIN_OFF: &str = "\u{F0404}"; // nf-md-pin_off
}

const ROW_HEIGHT: f32 = 36.0;

fn label_text(icon: Option<&str>, label: &str) -> String {
    match icon {
        Some(i) if label.is_empty() => i.to_string(),
        Some(i) => format!("{i}  {label}"),
        None => label.to_string(),
    }
}

/// Frameless 28x28 icon button with a `raised` hover fill.
pub fn icon_button(ui: &mut Ui, icon: &str, tooltip: &str) -> Response {
    let p = palette();
    let (rect, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
    resp.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), tooltip));
    if ui.is_rect_visible(rect) {
        let hovered = resp.hovered() || resp.has_focus();
        if hovered {
            let fill = if resp.is_pointer_button_down_on() {
                p.selection
            } else {
                p.raised
            };
            ui.painter().rect_filled(rect, theme::small_radius(), fill);
        }
        if resp.has_focus() {
            ui.painter()
                .rect_stroke(rect, theme::small_radius(), Stroke::new(1.0_f32, p.accent));
        }
        let color = if !ui.is_enabled() {
            p.fg_muted
        } else if hovered {
            p.fg
        } else {
            p.fg_dim
        };
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon,
            FontId::proportional(16.0),
            color,
        );
    }
    resp.on_hover_text(tooltip)
}

/// Framed secondary button, optionally with a leading icon.
pub fn button(ui: &mut Ui, icon: Option<&str>, label: &str) -> Response {
    ui.add(egui::Button::new(label_text(icon, label)))
}

/// Accent-filled primary button.
pub fn primary_button(ui: &mut Ui, icon: Option<&str>, label: &str) -> Response {
    let p = palette();
    ui.add(
        egui::Button::new(RichText::new(label_text(icon, label)).color(p.on_accent))
            .fill(p.accent)
            .stroke(Stroke::NONE),
    )
}

/// Gap kept between the title and the right-side controls.
const HEADER_GAP: f32 = 12.0;

/// Page title on the left, `right_side` controls right-aligned on the same
/// row, and a 1px rule underneath.
///
/// When the title and the controls don't fit on one row, the controls move to
/// a second row under the title, left-aligned (the block keeps its
/// right-to-left internal order, so the first widget added is still the
/// rightmost). The controls' width is measured while they are drawn and
/// remembered per title, so the switch happens from the second frame on and
/// doesn't flicker afterwards. In Compact windows the title is 17pt instead
/// of 20pt. Keep the controls compact (icon buttons, short combos): a block
/// wider than the window still overflows.
pub fn page_header(ui: &mut Ui, title: &str, right_side: impl FnOnce(&mut Ui)) {
    let p = palette();
    let compact = layout::width_class(ui.ctx()) == layout::WidthClass::Compact;
    let size = if compact { 17.0 } else { 20.0 };
    let font = theme::bold(size);
    let memo_id = ui.id().with(("page_header_controls", title));
    let controls_w: Option<f32> = ui.ctx().data(|d| d.get_temp(memo_id));
    let avail = ui.available_width();
    let title_w = ui
        .painter()
        .layout_no_wrap(title.to_string(), font.clone(), p.fg)
        .size()
        .x;
    let wrap = controls_w.is_some_and(|w| w > 0.0 && title_w + w + HEADER_GAP > avail);

    egui::Frame::none()
        .inner_margin(Margin::symmetric(0.0, 8.0))
        .show(ui, |ui| {
            let measured = if wrap {
                ui.add(egui::Label::new(RichText::new(title).font(font).color(p.fg)).truncate());
                ui.add_space(4.0);
                let width = controls_w.unwrap_or(0.0).min(ui.available_width());
                let top_left = ui.cursor().min;
                let block = Rect::from_min_size(top_left, vec2(width, 28.0));
                let mut child = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(block)
                        .layout(Layout::right_to_left(Align::Center)),
                );
                right_side(&mut child);
                let used = child.min_rect().union(block);
                ui.allocate_rect(used, Sense::hover());
                block.right() - child.min_rect().left()
            } else {
                ui.horizontal(|ui| {
                    ui.set_min_height(28.0);
                    ui.add(
                        egui::Label::new(RichText::new(title).font(font).color(p.fg)).truncate(),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let right = ui.max_rect().right();
                        right_side(ui);
                        right - ui.min_rect().left()
                    })
                    .inner
                })
                .inner
            };
            ui.ctx()
                .data_mut(|d| d.insert_temp(memo_id, measured.max(0.0)));
        });
    rule(ui);
}

/// 1px `border` line across the available width.
fn rule(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, palette().border);
}

/// 14pt bold section heading.
pub fn section(ui: &mut Ui, text: &str) {
    ui.add_space(8.0);
    ui.label(
        RichText::new(text)
            .font(theme::bold(14.0))
            .color(palette().fg),
    );
    ui.add_space(2.0);
}

/// Small tinted label: `color` text on a ~20% alpha fill of `color`.
pub fn pill(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = TextStyle::Small.resolve(ui.style());
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let size = galley.size() + vec2(12.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, theme::small_radius(), color.gamma_multiply(0.2));
        let pos = rect.center() - galley.size() * 0.5;
        ui.painter().galley(pos, galley, color);
    }
    resp
}

/// The 2px leading-edge bar that marks the active/selected item.
pub fn accent_bar(painter: &Painter, rect: Rect) {
    let bar = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
    painter.rect_filled(bar, 0.0, palette().accent);
}

/// Leading-edge cursor bar: `accent` when the row's pane is active (owns the
/// keyboard), `fg_muted` when the row is merely the remembered selection of
/// an inactive pane.
pub fn cursor_row_bar(painter: &Painter, rect: Rect, active: bool) {
    let bar = Rect::from_min_size(rect.min, vec2(2.0, rect.height()));
    let p = palette();
    painter.rect_filled(bar, 0.0, if active { p.accent } else { p.fg_muted });
}

/// Full-width truncating row. Selected rows get the selection fill and a
/// leading bar; `trailing` is right-aligned in `fg_dim`. `active` says
/// whether this row's pane owns the keyboard cursor (accent bar) or not
/// (`fg_muted` bar).
pub fn select_row_active(
    ui: &mut Ui,
    selected: bool,
    active: bool,
    text: &str,
    trailing: Option<&str>,
) -> Response {
    let color = palette().fg_dim;
    select_row_status(ui, selected, active, text, trailing.map(|t| (t, color)))
}

/// [`select_row_active`] with the trailing text in a color of its own.
pub fn select_row_status(
    ui: &mut Ui,
    selected: bool,
    active: bool,
    text: &str,
    trailing: Option<(&str, Color32)>,
) -> Response {
    let p = palette();
    let (rect, resp) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    resp.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, text)
    });
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let painter = ui.painter();
    if selected {
        painter.rect_filled(rect, 0.0, p.selection);
        cursor_row_bar(painter, rect, active);
    } else if resp.hovered() || resp.has_focus() {
        painter.rect_filled(rect, 0.0, p.raised);
    }

    let font = TextStyle::Body.resolve(ui.style());
    let pad = 12.0;
    let mut right = rect.right() - pad;
    if let Some((t, color)) = trailing {
        let g = painter.layout_no_wrap(t.to_string(), font.clone(), color);
        let pos = pos2(right - g.size().x, rect.center().y - g.size().y * 0.5);
        right = pos.x - 8.0;
        painter.galley(pos, g, color);
    }
    let width = (right - (rect.left() + pad)).max(0.0);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, p.fg);
    job.wrap = egui::text::TextWrapping {
        max_width: width,
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let g = painter.layout_job(job);
    let pos = pos2(rect.left() + pad, rect.center().y - g.size().y * 0.5);
    painter.galley(pos, g, p.fg);
    resp
}

/// Centered placeholder for an empty list or page.
pub fn empty_state(ui: &mut Ui, icon: &str, title: &str, hint: &str) {
    let p = palette();
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).clamp(16.0, 120.0));
        ui.label(RichText::new(icon).size(40.0).color(p.fg_muted));
        ui.add_space(8.0);
        ui.label(RichText::new(title).font(theme::bold(14.0)).color(p.fg_dim));
        if !hint.is_empty() {
            ui.label(RichText::new(hint).color(p.fg_muted));
        }
    });
}

/// Centered error with the message and (optionally) a retry button. Returns
/// true when retry was clicked.
pub fn error_state(ui: &mut Ui, message: &str, retry: bool) -> bool {
    let p = palette();
    let mut clicked = false;
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.25).clamp(16.0, 120.0));
        ui.label(RichText::new(icon::ERROR).size(32.0).color(p.danger));
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(message).color(p.fg)).wrap());
        if retry {
            ui.label(RichText::new("Check the connection, then try again.").color(p.fg_muted));
            ui.add_space(8.0);
            clicked = button(ui, Some(icon::REFRESH), "Try again").clicked();
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `page_header` for a few frames in a window of `width` points and
    /// returns the measured controls width and the header's height.
    fn run_header(width: f32, title: &str) -> (Option<f32>, f32) {
        let ctx = egui::Context::default();
        theme::install(&ctx, egui::ThemePreference::Dark);
        let mut height = 0.0;
        let mut memo = None;
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 400.0))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let top = ui.cursor().min.y;
                    let id = ui.id().with(("page_header_controls", title));
                    page_header(ui, title, |ui| {
                        ui.allocate_space(vec2(100.0, 20.0));
                        ui.allocate_space(vec2(100.0, 20.0));
                    });
                    height = ui.cursor().min.y - top;
                    memo = ui.ctx().data(|d| d.get_temp::<f32>(id));
                });
            });
        }
        (memo, height)
    }

    #[test]
    fn header_measures_controls_and_wraps_when_narrow() {
        let (memo, wide_h) = run_header(900.0, "Videos");
        let w = memo.expect("controls width remembered");
        assert!((190.0..=230.0).contains(&w), "measured {w}");
        let (_, narrow_h) = run_header(300.0, "A rather long page title");
        assert!(
            narrow_h > wide_h + 20.0,
            "narrow {narrow_h} vs wide {wide_h}"
        );
    }
}

/// One compact sort control: the direction glyph and the current field on
/// the button, the fields and the direction in its menu. Returns true when
/// either changed.
pub fn sort_menu<F: Copy + PartialEq>(
    ui: &mut Ui,
    tooltip: &str,
    field: &mut F,
    order: &mut SortOrder,
    all: &[F],
    label: fn(F) -> &'static str,
    default_order: fn(F) -> SortOrder,
) -> bool {
    let p = palette();
    let glyph = match order {
        SortOrder::Asc => icon::SORT_ASC,
        SortOrder::Desc => icon::SORT_DESC,
    };
    let text = RichText::new(format!("{glyph} {}", label(*field))).color(p.fg_dim);
    let mut changed = false;
    ui.menu_button(text, |ui| {
        for &f in all {
            if ui.selectable_label(*field == f, label(f)).clicked() {
                if *field != f {
                    *field = f;
                    *order = default_order(f);
                    changed = true;
                }
                ui.close_menu();
            }
        }
        ui.separator();
        for (o, name) in [
            (SortOrder::Asc, "Ascending"),
            (SortOrder::Desc, "Descending"),
        ] {
            if ui.selectable_label(*order == o, name).clicked() {
                if *order != o {
                    *order = o;
                    changed = true;
                }
                ui.close_menu();
            }
        }
    })
    .response
    .on_hover_text(tooltip);
    changed
}
