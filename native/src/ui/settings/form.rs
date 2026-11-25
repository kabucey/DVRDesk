//! The row grammar of the Settings form, and its keyboard cursor.
//!
//! Every control is a "stop". `j`/`k` walk the stops in drawing order and
//! `Enter`/`Space` use the one under the cursor. The cursor is kept apart
//! from egui's widget focus, so those letters are never typed into a field
//! by accident; a text field only takes focus when it is asked to.

use egui::{vec2, Response, RichText, Sense, Stroke, Ui};

use super::drafts::Block;
use crate::theme::{self, palette};
use crate::ui::kit::{self, icon};

/// Pane widths below which labels sit above their fields.
const STACK_BELOW: f32 = 480.0;
const ROW_PAD: f32 = 10.0;
const ROW_HEIGHT: f32 = 28.0;
/// Seconds a destructive button waits for the second press.
pub(super) const CONFIRM_SECS: f64 = 3.0;

/// Single-letter keys acting on whatever the cursor is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Cmd {
    Add,
    Test,
    Use,
    Delete,
    Reset,
}

/// Actions that need a second press.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Confirm {
    RemoveServer(String),
    RemoveTarget(String),
    Uninstall(String),
    ResetKeys,
    ResetCaptions,
    ResetGenres,
}

/// The line under a control.
pub(super) enum Note {
    None,
    Help(String),
    Warn(String),
    Problem(String),
}

impl Note {
    pub fn help(text: &str) -> Self {
        Note::Help(text.to_string())
    }
}

/// State of one frame's walk through the form.
#[derive(Default)]
pub(super) struct Form {
    /// Index of the stop under the keyboard cursor.
    pub cursor: usize,
    /// Whether the form pane has the keyboard (the cursor is only drawn then).
    pub active: bool,
    /// Stops drawn so far.
    pub count: usize,
    /// `Enter`/`Space` was pressed and no stop has taken it yet.
    pub activate: bool,
    /// The cursor moved by keyboard: scroll its stop into view.
    pub scroll: bool,
    pub cmd: Option<Cmd>,
    pub confirm: Option<(Confirm, f64)>,
    /// The block being drawn.
    pub block: Option<Block>,
    /// The block the cursor was in last frame, which `cmd` applies to.
    pub last_block: Option<Block>,
    pub cursor_block: Option<Block>,
    /// The block holding widget focus; its draft isn't applied yet.
    pub held: Option<Block>,
    /// A stop was clicked or focused, so the form pane takes the keyboard.
    pub engaged: bool,
    pub stacked: bool,
    pub label_w: f32,
    row_hit: bool,
}

impl Form {
    /// Sizes the label column from the pane's own width, not the window's.
    pub fn fit(&mut self, width: f32) {
        self.stacked = width < STACK_BELOW;
        self.label_w = if width >= 600.0 { 180.0 } else { 150.0 };
    }

    /// True when `cmd` was pressed with the cursor in the current block.
    pub fn hot(&self, cmd: Cmd) -> bool {
        self.cmd == Some(cmd) && self.block.is_some() && self.last_block == self.block
    }

    /// Registers `resp` as the next stop. Returns true when the keyboard
    /// used it this frame.
    pub fn track(&mut self, ui: &Ui, resp: &Response) -> bool {
        let index = self.count;
        self.count += 1;
        if resp.clicked() || resp.has_focus() || resp.dragged() {
            if self.cursor != index {
                resp.ctx.request_repaint();
            }
            self.cursor = index;
            self.engaged = true;
        }
        if resp.has_focus() {
            self.held = self.block.clone();
        }
        let here = self.cursor == index && (self.active || self.engaged);
        if !here {
            return false;
        }
        self.row_hit = true;
        self.cursor_block = self.block.clone();
        if self.scroll {
            resp.scroll_to_me(None);
        }
        // A focused widget already has egui's own accent outline.
        if !resp.has_focus() {
            ui.painter().rect_stroke(
                resp.rect.expand(2.0),
                theme::small_radius(),
                Stroke::new(1.0_f32, palette().accent),
            );
        }
        let used = self.activate && resp.enabled();
        if used {
            self.activate = false;
        }
        used
    }

    /// Gives a text or number control the keyboard.
    pub fn focus(&mut self, resp: &Response) {
        resp.request_focus();
        self.held = self.block.clone();
    }

    /// A row whose background and leading bar follow the cursor.
    fn band(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Ui, &mut Form)) {
        let p = palette();
        let background = ui.painter().add(egui::Shape::Noop);
        self.row_hit = false;
        let rect = egui::Frame::none()
            .inner_margin(egui::Margin::symmetric(ROW_PAD, 4.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                add(ui, self);
            })
            .response
            .rect;
        if self.row_hit {
            ui.painter().set(
                background,
                egui::epaint::RectShape::filled(rect, 0.0, p.raised.gamma_multiply(0.6)),
            );
            kit::cursor_row_bar(ui.painter(), rect, true);
        }
    }

    /// Label column beside the control, or above it when narrow.
    pub fn row(&mut self, ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui, &mut Form)) {
        self.band(ui, |ui, form| {
            if form.stacked {
                if !label.is_empty() {
                    ui.add(egui::Label::new(label).wrap());
                }
                add(ui, form);
            } else {
                ui.horizontal_top(|ui| {
                    let w = form.label_w;
                    ui.allocate_ui_with_layout(
                        vec2(w, ROW_HEIGHT),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(w);
                            ui.add_space(6.0);
                            ui.add(egui::Label::new(label).wrap());
                        },
                    );
                    ui.vertical(|ui| add(ui, form));
                });
            }
        });
    }

    /// A single-line text field. Returns true when the text changed.
    #[allow(clippy::too_many_arguments)]
    pub fn text_row(
        &mut self,
        ui: &mut Ui,
        label: &str,
        id: impl std::hash::Hash,
        text: &mut String,
        hint: &str,
        note: Note,
        focus_now: bool,
    ) -> bool {
        let mut changed = false;
        self.row(ui, label, |ui, form| {
            let problem = matches!(note, Note::Problem(_));
            changed = form.field(ui, id, text, hint, 440.0, problem, focus_now);
            show_note(ui, note);
        });
        changed
    }

    /// The text field itself, for rows that put more beside it.
    #[allow(clippy::too_many_arguments)]
    pub fn field(
        &mut self,
        ui: &mut Ui,
        id: impl std::hash::Hash,
        text: &mut String,
        hint: &str,
        max_width: f32,
        problem: bool,
        focus_now: bool,
    ) -> bool {
        let p = palette();
        let width = (ui.available_width() - 8.0).clamp(60.0, max_width);
        let resp = ui.add(
            egui::TextEdit::singleline(text)
                .id_salt(id)
                .desired_width(width)
                .margin(egui::Margin::symmetric(6.0, 5.0))
                .hint_text(RichText::new(hint).color(p.fg_muted)),
        );
        if focus_now {
            self.focus(&resp);
        }
        if self.track(ui, &resp) {
            self.focus(&resp);
        }
        if problem {
            ui.painter().rect_stroke(
                resp.rect,
                theme::small_radius(),
                Stroke::new(1.0_f32, p.danger),
            );
        }
        resp.changed()
    }

    /// A checkbox; its label toggles it too. Returns true when it flipped.
    pub fn toggle(
        &mut self,
        ui: &mut Ui,
        label: &str,
        value: &mut bool,
        enabled: bool,
        note: Note,
    ) -> bool {
        let mut changed = false;
        // Narrow panes put the label on the box itself rather than above it.
        let beside = self.stacked;
        let column = if beside { "" } else { label };
        self.row(ui, column, |ui, form| {
            ui.add_enabled_ui(enabled, |ui| {
                let resp = ui.checkbox(value, if beside { label } else { "" });
                changed = resp.changed();
                if form.track(ui, &resp) {
                    *value = !*value;
                    changed = true;
                }
            });
            show_note(ui, note);
        });
        changed
    }

    /// A number with its unit.
    pub fn number<T: egui::emath::Numeric>(
        &mut self,
        ui: &mut Ui,
        value: &mut T,
        range: std::ops::RangeInclusive<T>,
        unit: &str,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            let resp = ui.add_sized(
                vec2(72.0, ROW_HEIGHT),
                egui::DragValue::new(value).range(range),
            );
            changed = resp.changed();
            if self.track(ui, &resp) {
                self.focus(&resp);
            }
            ui.label(RichText::new(unit).small().color(palette().fg_dim));
        });
        changed
    }

    /// A slider with its value. Focused, the arrow keys step it.
    pub fn slider<T: egui::emath::Numeric>(
        &mut self,
        ui: &mut Ui,
        value: &mut T,
        range: std::ops::RangeInclusive<T>,
    ) -> bool {
        ui.spacing_mut().slider_width = (ui.available_width() - 80.0).clamp(60.0, 200.0);
        // The theme's control fill is too close to the page to show a rail.
        ui.visuals_mut().widgets.inactive.bg_fill = palette().selection;
        let resp = ui.add(
            egui::Slider::new(value, range)
                .suffix("%")
                .trailing_fill(true),
        );
        if self.track(ui, &resp) {
            self.focus(&resp);
        }
        resp.changed()
    }

    pub fn button(&mut self, ui: &mut Ui, icon: Option<&str>, label: &str) -> bool {
        let resp = kit::button(ui, icon, label);
        self.track(ui, &resp) || resp.clicked()
    }

    pub fn primary(&mut self, ui: &mut Ui, icon: Option<&str>, label: &str) -> bool {
        let resp = kit::primary_button(ui, icon, label);
        self.track(ui, &resp) || resp.clicked()
    }

    pub fn choice(&mut self, ui: &mut Ui, selected: bool, label: &str) -> bool {
        let resp = ui.selectable_label(selected, label);
        self.track(ui, &resp) || resp.clicked()
    }

    /// A button that asks again before acting. `hotkey` presses it from
    /// elsewhere in its block.
    pub fn confirm_button(
        &mut self,
        ui: &mut Ui,
        key: Confirm,
        icon: Option<&str>,
        label: &str,
        hotkey: bool,
    ) -> bool {
        let p = palette();
        let armed = self.confirm.as_ref().is_some_and(|(k, _)| *k == key);
        let resp = if armed {
            ui.add(
                egui::Button::new(
                    RichText::new(format!("{}  Confirm: {label}", icon::WARNING)).color(p.danger),
                )
                .stroke(Stroke::new(1.0_f32, p.danger)),
            )
        } else {
            kit::button(ui, icon, label)
        };
        if !(self.track(ui, &resp) || resp.clicked() || hotkey) {
            return false;
        }
        if armed {
            self.confirm = None;
            true
        } else {
            let until = ui.input(|i| i.time) + CONFIRM_SECS;
            self.confirm = Some((key, until));
            ui.ctx().request_repaint();
            false
        }
    }

    /// Buttons wrapped onto as many lines as they need, under the controls.
    pub fn actions(&mut self, ui: &mut Ui, add: impl FnOnce(&mut Ui, &mut Form)) {
        self.row(ui, "", |ui, form| {
            ui.horizontal_wrapped(|ui| add(ui, form));
        });
    }

    /// A show/hide header for optional parts of a page.
    pub fn disclosure(&mut self, ui: &mut Ui, label: &str, open: &mut bool) {
        self.band(ui, |ui, form| {
            let glyph = if *open {
                icon::CHEVRON_DOWN
            } else {
                icon::CHEVRON_RIGHT
            };
            let resp = ui.add(
                egui::Button::new(format!("{glyph}  {label}"))
                    .frame(false)
                    .wrap()
                    .sense(Sense::click()),
            );
            if form.track(ui, &resp) || resp.clicked() {
                *open = !*open;
                ui.ctx().request_repaint();
            }
        });
    }
}

/// Content aligned with the rows that isn't itself a row.
pub(super) fn indent(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::none()
        .inner_margin(egui::Margin::symmetric(ROW_PAD, 0.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

pub(super) fn text(ui: &mut Ui, text: &str, color: egui::Color32) {
    indent(ui, |ui| {
        ui.add(egui::Label::new(RichText::new(text).small().color(color)).wrap());
    });
}

pub(super) fn help(ui: &mut Ui, message: &str) {
    text(ui, message, palette().fg_dim);
}

/// A section inside a page.
pub(super) fn section(ui: &mut Ui, title: &str) {
    ui.add_space(12.0);
    indent(ui, |ui| kit::section(ui, title));
}

pub(super) fn rule(ui: &mut Ui) {
    ui.add_space(6.0);
    indent(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, palette().border);
    });
    ui.add_space(6.0);
}

pub(super) fn show_note(ui: &mut Ui, note: Note) {
    let p = palette();
    let (message, color) = match note {
        Note::None => return,
        Note::Help(t) => (t, p.fg_dim),
        // Full-strength text: several themes' yellow is too faint to read.
        Note::Warn(t) => (format!("{} {t}", icon::WARNING), p.fg),
        Note::Problem(t) => (format!("{} {t}", icon::ERROR), p.danger),
    };
    ui.add(egui::Label::new(RichText::new(message).small().color(color)).wrap());
}
