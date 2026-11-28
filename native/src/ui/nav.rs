//! Keyboard navigation shared by every screen and the shell.
//!
//! Keys are read only when [`keys_enabled`] says so: no text field has
//! focus, no popup/menu is open, the player isn't covering the window and no
//! shell modal (the `?` overlay) is up. Printable keys are matched on
//! `Event::Text` so they work on any keyboard layout, and only when no
//! Ctrl/Alt/Cmd modifier is held. A reported key is consumed (removed from
//! the frame's events) so nothing else sees it.

// Phase 3A ships the API ahead of its callers; remove once every screen adopts it.

use egui::{Context, Event, Id, Key, Modifiers, Response, Ui};

/// What a list/detail screen reacts to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKey {
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
    /// Enter, `l`, Right: focus into the detail pane.
    Open,
    /// Esc, `h`, Left, Backspace: focus back to the list.
    Back,
    /// `p`
    Play,
    /// `w`
    ToggleWatched,
    /// `d`, `D`, `x`, Delete
    Delete,
}

/// Shell-level shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlobalKey {
    /// `1`..`8`: index 0..=7 in sidebar order (Recent, Live, TV shows,
    /// Movies, Videos, Collections, Downloads, Search).
    Goto(usize),
    /// `,`
    Settings,
    /// `/`
    Search,
    /// `[`
    ToggleSidebar,
    /// `?`
    Help,
}

fn player_flag_id() -> Id {
    Id::new("nav_player_open")
}
fn modal_flag_id() -> Id {
    Id::new("nav_modal_open")
}
fn search_focus_id() -> Id {
    Id::new("nav_search_focus")
}

/// Shell: tell the screens whether the player overlay is covering the window
/// this frame. Call every frame before screens render.
pub fn set_player_open(ctx: &Context, open: bool) {
    ctx.data_mut(|d| d.insert_temp(player_flag_id(), open));
}

/// Shell: tell the screens a shell-level modal (the `?` overlay) is open.
pub fn set_modal_open(ctx: &Context, open: bool) {
    ctx.data_mut(|d| d.insert_temp(modal_flag_id(), open));
}

/// Whether screen/global keys should be read this frame.
pub fn keys_enabled(ctx: &Context) -> bool {
    if ctx.wants_keyboard_input() || ctx.memory(|m| m.any_popup_open()) {
        return false;
    }
    let flag = |id| ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    !(flag(player_flag_id()) || flag(modal_flag_id()))
}

/// Ask the next screen that has a search field to focus it (one-shot).
pub fn request_search_focus(ctx: &Context) {
    ctx.data_mut(|d| d.insert_temp(search_focus_id(), true));
}

/// Screens with a search field: returns true once after a request, and
/// clears it. Call `resp.request_focus()` on the field when it returns true.
pub fn take_search_focus(ctx: &Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(search_focus_id()))
        .unwrap_or(false)
}

fn key_to_list(key: Key) -> Option<ListKey> {
    Some(match key {
        Key::ArrowDown => ListKey::Down,
        Key::ArrowUp => ListKey::Up,
        Key::Home => ListKey::Top,
        Key::End => ListKey::Bottom,
        Key::PageUp => ListKey::PageUp,
        Key::PageDown => ListKey::PageDown,
        Key::Enter | Key::ArrowRight => ListKey::Open,
        Key::Escape | Key::ArrowLeft | Key::Backspace => ListKey::Back,
        Key::Delete => ListKey::Delete,
        _ => return None,
    })
}

fn text_to_list(text: &str) -> Option<ListKey> {
    Some(match text {
        "j" => ListKey::Down,
        "k" => ListKey::Up,
        "g" => ListKey::Top,
        "G" => ListKey::Bottom,
        "l" => ListKey::Open,
        "h" => ListKey::Back,
        "p" => ListKey::Play,
        "w" => ListKey::ToggleWatched,
        "d" | "D" | "x" => ListKey::Delete,
        _ => return None,
    })
}

fn text_to_global(text: &str) -> Option<GlobalKey> {
    Some(match text {
        "1" => GlobalKey::Goto(0),
        "2" => GlobalKey::Goto(1),
        "3" => GlobalKey::Goto(2),
        "4" => GlobalKey::Goto(3),
        "5" => GlobalKey::Goto(4),
        "6" => GlobalKey::Goto(5),
        "7" => GlobalKey::Goto(6),
        "8" => GlobalKey::Goto(7),
        "," => GlobalKey::Settings,
        "/" => GlobalKey::Search,
        "[" => GlobalKey::ToggleSidebar,
        "?" => GlobalKey::Help,
        _ => return None,
    })
}

/// Pure event classifier, so the mapping is testable without a Context.
fn classify_list(ev: &Event, held: Modifiers) -> Option<ListKey> {
    match ev {
        Event::Key {
            key,
            pressed: true,
            modifiers,
            ..
        } if modifiers.is_none() => key_to_list(*key),
        Event::Text(t) if !held.ctrl && !held.alt && !held.command => text_to_list(t),
        _ => None,
    }
}

fn classify_global(ev: &Event, held: Modifiers) -> Option<GlobalKey> {
    match ev {
        Event::Text(t) if !held.ctrl && !held.alt && !held.command => text_to_global(t),
        _ => None,
    }
}

/// Removes and returns the first event `classify` recognises.
fn take_event<T>(ctx: &Context, classify: impl Fn(&Event, Modifiers) -> Option<T>) -> Option<T> {
    ctx.input_mut(|i| {
        let held = i.modifiers;
        let idx = i.events.iter().position(|e| classify(e, held).is_some())?;
        let ev = i.events.remove(idx);
        classify(&ev, held)
    })
}

/// The list/pane key pressed this frame, consumed; `None` when keys are
/// disabled (see [`keys_enabled`]) or nothing relevant was pressed.
///
/// Arrow keys also drop egui's widget focus ring: egui moves focus with
/// arrows before the app runs, which would otherwise leave a stray focus
/// outline on whatever neighbouring row it landed on.
pub fn list_keys(ctx: &Context) -> Option<ListKey> {
    if !keys_enabled(ctx) {
        return None;
    }
    let key = take_event(ctx, classify_list)?;
    ctx.memory_mut(|m| {
        if let Some(id) = m.focused() {
            m.surrender_focus(id);
        }
    });
    Some(key)
}

/// The shell-level key pressed this frame, consumed; `None` when disabled.
pub fn global_keys(ctx: &Context) -> Option<GlobalKey> {
    if !keys_enabled(ctx) {
        return None;
    }
    take_event(ctx, classify_global)
}

/// Pure cursor movement for lists of `len` rows; `page` is rows per page.
///
/// * Empty list: `None`.
/// * `None` cursor: any movement key lands on row 0 (`Bottom` on the last).
/// * Moves clamp at both ends (no wrap); a stale cursor past the end is
///   clamped first.
/// * Non-movement keys (Open, Back, Play, ...) return the clamped cursor.
pub fn move_cursor(cur: Option<usize>, len: usize, key: ListKey, page: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let last = len - 1;
    let page = page.max(1);
    let cur = cur.map(|c| c.min(last));
    match key {
        ListKey::Top => Some(0),
        ListKey::Bottom => Some(last),
        ListKey::Down => Some(cur.map_or(0, |c| (c + 1).min(last))),
        ListKey::Up => Some(cur.map_or(0, |c| c.saturating_sub(1))),
        ListKey::PageDown => Some(cur.map_or(0, |c| (c + page).min(last))),
        ListKey::PageUp => Some(cur.map_or(0, |c| c.saturating_sub(page))),
        _ => cur,
    }
}

/// Applies `key` to `cursor`; returns true when the cursor changed (so the
/// screen can scroll the row into view and update its detail pane).
pub fn apply_move(cursor: &mut Option<usize>, len: usize, key: ListKey, page: usize) -> bool {
    let next = move_cursor(*cursor, len, key, page);
    let moved = next != *cursor;
    *cursor = next;
    moved
}

/// Rows per page for `PageUp`/`PageDown`, from the visible height.
pub fn page_rows(ui: &Ui, row_height: f32) -> usize {
    if row_height <= 0.0 {
        return 1;
    }
    ((ui.available_height() / row_height).floor() as usize)
        .saturating_sub(1)
        .max(1)
}

/// Call on each row's response after a keyboard move: scrolls the cursor row
/// into view when `moved` and this row is the cursor row.
///
/// ```ignore
/// let r = kit::select_row_active(ui, selected, active, &name, None);
/// nav::scroll_if_moved(&r, moved && i == cursor);
/// ```
/// Asks the row for `item` to scroll into view once it renders. For
/// screens whose cursor moves by changing the route (the new selection only
/// shows next frame), scrolling in the frame of the key press would land
/// on the old row; this waits for the right one. It scrolls on two frames,
/// so a detail panel that changes height under the list can't leave the
/// row half hidden.
pub fn request_scroll(ctx: &egui::Context, item: impl std::hash::Hash) {
    let target = egui::Id::new(item);
    ctx.data_mut(|d| d.insert_temp(scroll_request_id(), (target, 2u8)));
}

/// Pairs with [`request_scroll`]: call for every row with its item key.
pub fn scroll_if_requested(resp: &Response, item: impl std::hash::Hash) {
    let ctx = &resp.ctx;
    let Some((target, left)) = ctx.data(|d| d.get_temp::<(egui::Id, u8)>(scroll_request_id()))
    else {
        return;
    };
    if target != egui::Id::new(item) {
        return;
    }
    resp.scroll_to_me(None);
    ctx.data_mut(|d| {
        if left > 1 {
            d.insert_temp(scroll_request_id(), (target, left - 1));
        } else {
            d.remove::<(egui::Id, u8)>(scroll_request_id());
        }
    });
    ctx.request_repaint();
}

fn scroll_request_id() -> egui::Id {
    egui::Id::new("nav_scroll_request")
}

pub fn scroll_if_moved(resp: &Response, is_cursor_row_and_moved: bool) {
    if is_cursor_row_and_moved {
        resp.scroll_to_me(None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ListKey::*;

    #[test]
    fn empty_list_has_no_cursor() {
        for k in [Up, Down, Top, Bottom, PageUp, PageDown, Open, Back] {
            assert_eq!(move_cursor(None, 0, k, 10), None);
            assert_eq!(move_cursor(Some(3), 0, k, 10), None);
        }
    }

    #[test]
    fn none_cursor_lands_on_first_or_last() {
        assert_eq!(move_cursor(None, 5, Down, 3), Some(0));
        assert_eq!(move_cursor(None, 5, Up, 3), Some(0));
        assert_eq!(move_cursor(None, 5, PageDown, 3), Some(0));
        assert_eq!(move_cursor(None, 5, PageUp, 3), Some(0));
        assert_eq!(move_cursor(None, 5, Top, 3), Some(0));
        assert_eq!(move_cursor(None, 5, Bottom, 3), Some(4));
        assert_eq!(move_cursor(None, 5, Open, 3), None);
        assert_eq!(move_cursor(None, 5, Play, 3), None);
    }

    #[test]
    fn single_step_clamps() {
        assert_eq!(move_cursor(Some(0), 5, Up, 3), Some(0));
        assert_eq!(move_cursor(Some(0), 5, Down, 3), Some(1));
        assert_eq!(move_cursor(Some(3), 5, Down, 3), Some(4));
        assert_eq!(move_cursor(Some(4), 5, Down, 3), Some(4));
        assert_eq!(move_cursor(Some(4), 5, Up, 3), Some(3));
        assert_eq!(move_cursor(Some(0), 1, Down, 3), Some(0));
    }

    #[test]
    fn top_and_bottom() {
        assert_eq!(move_cursor(Some(2), 5, Top, 3), Some(0));
        assert_eq!(move_cursor(Some(2), 5, Bottom, 3), Some(4));
        assert_eq!(move_cursor(Some(0), 1, Bottom, 3), Some(0));
    }

    #[test]
    fn page_moves() {
        assert_eq!(move_cursor(Some(1), 20, PageDown, 5), Some(6));
        assert_eq!(move_cursor(Some(17), 20, PageDown, 5), Some(19));
        assert_eq!(move_cursor(Some(19), 20, PageDown, 5), Some(19));
        assert_eq!(move_cursor(Some(7), 20, PageUp, 5), Some(2));
        assert_eq!(move_cursor(Some(3), 20, PageUp, 5), Some(0));
        // A zero page still moves one row.
        assert_eq!(move_cursor(Some(3), 20, PageDown, 0), Some(4));
        assert_eq!(move_cursor(Some(3), 20, PageUp, 0), Some(2));
    }

    #[test]
    fn stale_cursor_is_clamped() {
        assert_eq!(move_cursor(Some(50), 5, Down, 3), Some(4));
        assert_eq!(move_cursor(Some(50), 5, Up, 3), Some(3));
        assert_eq!(move_cursor(Some(50), 5, Open, 3), Some(4));
    }

    #[test]
    fn non_movement_keys_keep_cursor() {
        for k in [Open, Back, Play, ToggleWatched, Delete] {
            assert_eq!(move_cursor(Some(2), 5, k, 3), Some(2));
        }
    }

    #[test]
    fn apply_move_reports_change() {
        let mut c = Some(4);
        assert!(!apply_move(&mut c, 5, Down, 3));
        assert!(apply_move(&mut c, 5, Up, 3));
        assert_eq!(c, Some(3));
        let mut c = None;
        assert!(apply_move(&mut c, 5, Down, 3));
        assert_eq!(c, Some(0));
        let mut c = None;
        assert!(!apply_move(&mut c, 0, Down, 3));
    }

    fn text(t: &str) -> Event {
        Event::Text(t.to_string())
    }
    fn key(k: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key: k,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn vim_keys_need_no_modifiers() {
        assert_eq!(classify_list(&text("j"), Modifiers::NONE), Some(Down));
        assert_eq!(classify_list(&text("G"), Modifiers::SHIFT), Some(Bottom));
        assert_eq!(classify_list(&text("g"), Modifiers::NONE), Some(Top));
        assert_eq!(classify_list(&text("j"), Modifiers::CTRL), None);
        assert_eq!(classify_list(&text("j"), Modifiers::ALT), None);
        assert_eq!(classify_list(&text("j"), Modifiers::COMMAND), None);
        assert_eq!(classify_list(&text("z"), Modifiers::NONE), None);
    }

    #[test]
    fn special_keys_map() {
        let n = Modifiers::NONE;
        assert_eq!(classify_list(&key(Key::ArrowDown, n), n), Some(Down));
        assert_eq!(classify_list(&key(Key::Home, n), n), Some(Top));
        assert_eq!(classify_list(&key(Key::End, n), n), Some(Bottom));
        assert_eq!(classify_list(&key(Key::PageUp, n), n), Some(PageUp));
        assert_eq!(classify_list(&key(Key::Enter, n), n), Some(Open));
        assert_eq!(classify_list(&key(Key::Escape, n), n), Some(Back));
        assert_eq!(classify_list(&key(Key::Backspace, n), n), Some(Back));
        assert_eq!(classify_list(&key(Key::Delete, n), n), Some(Delete));
        assert_eq!(
            classify_list(&key(Key::ArrowDown, Modifiers::CTRL), Modifiers::CTRL),
            None
        );
        assert_eq!(
            classify_list(&key(Key::ArrowDown, Modifiers::SHIFT), Modifiers::SHIFT),
            None
        );
        let released = Event::Key {
            key: Key::ArrowDown,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: n,
        };
        assert_eq!(classify_list(&released, n), None);
    }

    #[test]
    fn global_text_keys() {
        let n = Modifiers::NONE;
        assert_eq!(classify_global(&text("1"), n), Some(GlobalKey::Goto(0)));
        assert_eq!(classify_global(&text("8"), n), Some(GlobalKey::Goto(7)));
        assert_eq!(classify_global(&text("9"), n), None);
        assert_eq!(classify_global(&text(","), n), Some(GlobalKey::Settings));
        assert_eq!(classify_global(&text("/"), n), Some(GlobalKey::Search));
        assert_eq!(
            classify_global(&text("["), n),
            Some(GlobalKey::ToggleSidebar)
        );
        assert_eq!(
            classify_global(&text("?"), Modifiers::SHIFT),
            Some(GlobalKey::Help)
        );
        assert_eq!(classify_global(&text("1"), Modifiers::CTRL), None);
    }

    #[test]
    fn keys_consumed_and_gated() {
        let ctx = Context::default();
        let run = |ctx: &Context, events: Vec<Event>| {
            let mut got = None;
            let mut left = 0;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    got = list_keys(ctx);
                    left = ctx.input(|i| i.events.len());
                },
            );
            (got, left)
        };
        assert_eq!(run(&ctx, vec![text("j")]), (Some(Down), 0));
        assert_eq!(run(&ctx, vec![text("q")]), (None, 1));
        // Player open: disabled, event left alone.
        set_player_open(&ctx, true);
        assert_eq!(run(&ctx, vec![text("j")]), (None, 1));
        set_player_open(&ctx, false);
        set_modal_open(&ctx, true);
        assert_eq!(run(&ctx, vec![text("j")]), (None, 1));
        set_modal_open(&ctx, false);
        assert_eq!(run(&ctx, vec![text("j")]), (Some(Down), 0));
    }

    #[test]
    fn search_focus_is_one_shot() {
        let ctx = Context::default();
        assert!(!take_search_focus(&ctx));
        request_search_focus(&ctx);
        assert!(take_search_focus(&ctx));
        assert!(!take_search_focus(&ctx));
    }

    #[test]
    fn delete_letters() {
        for t in ["d", "D", "x"] {
            assert_eq!(super::text_to_list(t), Some(super::ListKey::Delete), "{t}");
        }
    }
}
