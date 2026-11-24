pub mod collections;
pub mod downloads_screen;
pub mod file_details;
pub mod guide_dialog;
pub mod kit;
pub mod layout;
pub mod library;
pub mod live;
pub mod media_card;
pub mod movies;
pub mod mpv_needed;
pub mod nav;
pub mod player_overlay;
pub mod recent;
pub mod recording_detail;
pub mod search;
pub mod settings;
pub mod thumb;
pub mod tv_shows;

/// Shared across every screen's fetch state — the Rust analogue of a
/// per-page `useState` tracking loading/error/ready, since egui has no
/// framework-level equivalent of React Suspense/query hooks.
pub enum Loaded<T> {
    Idle,
    Loading,
    Ready(T),
    Err(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Asc,
    Desc,
}

/// Reserves the paint slot for a list row's hover highlight. Call it just
/// before drawing the row and hand the result to `row_click`, which fills
/// it in — so the highlight sits *behind* the row's thumbnail and text,
/// even though whether the row is hovered is only known once it's drawn.
pub fn row_background(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    ui.painter().add(egui::Shape::Noop)
}

/// Makes an entire already-drawn region (typically a thumbnail next to a
/// `selectable_truncated_label`) respond to clicks as one unit, instead of
/// only whichever inner widget happens to sense clicks on its own — by
/// default that's just the text label, since a plain thumbnail image has
/// no click sense at all. The old app's list rows were each a single
/// `<button>` wrapping both the logo and the title; this is the egui
/// equivalent, called with the `Response.rect` from the `ui.horizontal()`
/// that drew the row.
///
/// Also highlights the whole row on mouseover, into `background` (from
/// `row_background`). The label's own hover highlight never showed in
/// these rows: this click area is registered on top of it, so the label
/// itself is never the hovered widget.
pub fn row_click(
    ui: &mut egui::Ui,
    background: egui::layers::ShapeIdx,
    row_rect: egui::Rect,
    id_source: impl std::hash::Hash,
) -> egui::Response {
    let id = ui.make_persistent_id(id_source);
    let response = ui.interact(row_rect, id, egui::Sense::click());
    if response.hovered() {
        ui.painter().set(
            background,
            egui::epaint::RectShape::filled(
                row_rect.expand(2.0),
                crate::theme::small_radius(),
                crate::theme::palette().raised,
            ),
        );
    }
    response
}

/// Whether winit will pick its Wayland backend — it does whenever
/// `WAYLAND_DISPLAY`/`WAYLAND_SOCKET` is set.
pub fn wayland_session() -> bool {
    static WAYLAND: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *WAYLAND.get_or_init(|| {
        cfg!(target_os = "linux")
            && (std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("WAYLAND_SOCKET").is_some())
    })
}

/// Hint for controls that ask the window to stay on top. Wayland gives apps
/// no way to do that (winit's `set_window_level` is a no-op there), so on a
/// Wayland session this says how to do it from the compositor instead
/// (Hyprland's float and pin bindings, or GNOME's window menu). `None`
/// elsewhere, where the request works.
pub fn always_on_top_hint() -> Option<&'static str> {
    if !wayland_session() {
        return None;
    }
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        Some(
            "Wayland doesn't let apps keep a window on top. Float the window and pin it \
             with your Hyprland pin binding to keep it on top.",
        )
    } else {
        Some(
            "Wayland doesn't let apps keep a window on top. In GNOME, press Alt+Space \
             on the window and choose Always on Top.",
        )
    }
}
