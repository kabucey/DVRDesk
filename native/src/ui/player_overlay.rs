//! Full-screen playback overlay. Matches the old app's design exactly:
//! `VideoPlayer` rendered at the App root next to `<Routes>`, on top of
//! whatever page is active underneath, not as a route/Screen of its own —
//! see the plan's §3 state/navigation model.
//!
//! In picture-in-picture mode the same controls and video render into a
//! separate always-on-top native window instead, leaving the main window
//! free to browse. That works because eframe's glow backend draws every
//! viewport with one shared GL context (one surface per window), so mpv's
//! render context — created against the root window — can paint into the
//! PIP window's framebuffer unchanged.
//!
//! Remaining work not yet in here: the real mpv event thread (still
//! per-frame polling), the old app's manual-seek override tracking for
//! commercial auto-skip (meaningful now that real seeking exists, but not
//! ported yet).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::player::captions::{CaptionKind, CaptionMode, CaptionTrack};
use crate::player::Player;
use crate::player::{commercial_skip, keybindings};
use crate::state::now_playing::{LiveLag, NowPlaying};
use crate::state::settings::{KeybindingsConfig, SkipIntervalsConfig};
use crate::theme;
use crate::ui::kit::{self, icon};

/// How long the pointer has to sit still before a live channel's controls
/// auto-hide.
const CONTROLS_HIDE_DELAY: Duration = Duration::from_secs(3);

/// Playback speeds offered for recordings and videos.
const SPEEDS: [f64; 7] = [0.5, 0.75, 1.0, 1.25, 1.5, 1.75, 2.0];

/// PIP window size when nothing has been shown docked yet (16:9) —
/// otherwise it opens at the docked picture's size (`pip_open_size`).
const PIP_DEFAULT_SIZE: [f32; 2] = [640.0, 360.0];
const PIP_MIN_SIZE: [f32; 2] = [240.0, 135.0];

/// The PIP window's opening size: the picture as it was shown docked — the
/// docked video area minus mpv's letterbox bars — or the default before
/// anything has been shown docked.
fn pip_open_size(docked: Option<egui::Vec2>, aspect: Option<f32>) -> egui::Vec2 {
    let Some(area) = docked.filter(|a| a.x >= 1.0 && a.y >= 1.0) else {
        return PIP_DEFAULT_SIZE.into();
    };
    let picture = match aspect {
        Some(aspect) if area.x / area.y > aspect => egui::vec2(area.y * aspect, area.y),
        Some(aspect) => egui::vec2(area.x, area.x / aspect),
        None => area,
    };
    picture.max(PIP_MIN_SIZE.into())
}

fn speed_label(speed: f64) -> String {
    format!("{speed}x")
}

#[derive(Default)]
pub struct PlayerOverlayAction {
    /// Caller tears down playback (stop the player, clear `now_playing`)
    /// since this module doesn't own that state.
    pub close: bool,
    /// `Some` the frame the user picks a different caption option — caller
    /// applies it (this module only renders the picker; App owns
    /// caption_mode and the tick that actually calls `Player::set_sid`).
    pub new_caption_mode: Option<CaptionMode>,
    /// `Some` the frame the user toggles commercial auto-skip.
    pub new_skip_ads: Option<bool>,
    /// `Some` the frame the user picks a different playback speed.
    pub new_speed: Option<f64>,
    /// `Some` the frame the user toggles the stats-for-nerds panel.
    pub new_show_stats: Option<bool>,
    /// The user clicked Save Frame — caller picks the output path (it owns
    /// the configured cache directory) and calls `Player::save_video_frame`.
    pub save_frame: bool,
    /// `Some` the frame the user pops the video out into its own window
    /// (`true`) or docks it back (`false`, also sent when the PIP window's
    /// own close button is used).
    pub new_pip: Option<bool>,
    /// `Some` the frame the user pins (`true`) or unpins the controls.
    pub new_keep_controls_visible: Option<bool>,
}

impl PlayerOverlayAction {
    /// Folds `other` (a later action) into this one: flags OR together and
    /// later `Some` values win.
    fn has_any(&self) -> bool {
        self.close
            || self.save_frame
            || self.new_caption_mode.is_some()
            || self.new_skip_ads.is_some()
            || self.new_speed.is_some()
            || self.new_show_stats.is_some()
            || self.new_pip.is_some()
            || self.new_keep_controls_visible.is_some()
    }

    fn merge(&mut self, other: PlayerOverlayAction) {
        self.close |= other.close;
        self.save_frame |= other.save_frame;
        self.new_caption_mode = other.new_caption_mode.or(self.new_caption_mode);
        self.new_skip_ads = other.new_skip_ads.or(self.new_skip_ads);
        self.new_speed = other.new_speed.or(self.new_speed);
        self.new_show_stats = other.new_show_stats.or(self.new_show_stats);
        self.new_pip = other.new_pip.or(self.new_pip);
        self.new_keep_controls_visible = other
            .new_keep_controls_visible
            .or(self.new_keep_controls_visible);
    }
}

/// The PIP window's viewport id.
pub fn pip_viewport_id() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("player_pip")
}

/// What the popped-out player window renders from and reports back through.
///
/// The PIP is a *deferred* viewport: it repaints on its own (driven by
/// mpv's new-frame callback) without re-running the main window's UI, so
/// its callback can't borrow from `App`. Instead the main pass copies the
/// display state in here every pass it keeps the window alive, and the PIP
/// leaves the actions it produces in `pending` for the next main pass to
/// apply. Everything is touched on the event-loop thread only — egui runs
/// deferred viewport callbacks there, between (never inside) main passes —
/// so the mutex is never contended.
pub struct PipState {
    player: Option<Arc<Player>>,
    now_playing: Option<NowPlaying>,
    caption_tracks: Vec<CaptionTrack>,
    caption_mode: CaptionMode,
    skip_ads: bool,
    speed: f64,
    showing_skip_toast: bool,
    skip_intervals: SkipIntervalsConfig,
    keybindings: KeybindingsConfig,
    diagnostics_enabled: bool,
    show_stats: bool,
    keep_controls_visible: bool,
    thumbs: Option<Arc<crate::player::thumbs::Thumbnails>>,
    controls_active_since: Instant,
    pending: PlayerOverlayAction,
}

pub type PipShared = Arc<Mutex<PipState>>;

pub fn new_pip_shared() -> PipShared {
    Arc::new(Mutex::new(PipState {
        player: None,
        now_playing: None,
        caption_tracks: Vec::new(),
        caption_mode: CaptionMode::Off,
        skip_ads: true,
        speed: 1.0,
        showing_skip_toast: false,
        skip_intervals: SkipIntervalsConfig::default(),
        keybindings: KeybindingsConfig::default(),
        diagnostics_enabled: false,
        show_stats: false,
        keep_controls_visible: false,
        thumbs: None,
        controls_active_since: Instant::now(),
        pending: PlayerOverlayAction::default(),
    }))
}

/// Drops the PIP's handles on the player (and the rest of its snapshot).
/// Called when the pop-out ends and on app exit, so the mpv player is freed
/// with the app rather than whenever egui gets around to dropping the
/// viewport's callback.
pub fn clear_pip_shared(shared: &PipShared) {
    let mut s = shared.lock().unwrap();
    s.player = None;
    s.now_playing = None;
    s.thumbs = None;
    s.caption_tracks = Vec::new();
    s.pending = PlayerOverlayAction::default();
}

/// Everything the overlay renders from — bundled so one body can be drawn
/// either docked over the main window or inside the PIP window.
struct View<'a> {
    player: &'a Player,
    now_playing: &'a NowPlaying,
    caption_tracks: &'a [CaptionTrack],
    caption_mode: CaptionMode,
    skip_ads: bool,
    speed: f64,
    showing_skip_toast: bool,
    skip_intervals: SkipIntervalsConfig,
    player_keybindings: &'a KeybindingsConfig,
    diagnostics_enabled: bool,
    show_stats: bool,
    pip: bool,
    keep_controls_visible: bool,
    thumbs: &'a crate::player::thumbs::Thumbnails,
}

#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    player: &Arc<Player>,
    now_playing: &NowPlaying,
    caption_tracks: &[CaptionTrack],
    caption_mode: CaptionMode,
    skip_ads: bool,
    speed: f64,
    showing_skip_toast: bool,
    skip_intervals: SkipIntervalsConfig,
    player_keybindings: &KeybindingsConfig,
    diagnostics_enabled: bool,
    show_stats: bool,
    pip: bool,
    keep_controls_visible: bool,
    controls_active_since: &mut Instant,
    thumbs: &Arc<crate::player::thumbs::Thumbnails>,
    pip_shared: &PipShared,
) -> PlayerOverlayAction {
    let mut view = View {
        player,
        now_playing,
        caption_tracks,
        caption_mode,
        skip_ads,
        speed,
        showing_skip_toast,
        skip_intervals,
        player_keybindings,
        diagnostics_enabled,
        show_stats,
        pip,
        keep_controls_visible,
        thumbs,
    };
    let mut action = PlayerOverlayAction::default();
    // No native multi-window support on this backend — the PIP can't leave
    // the main window, so stay docked.
    let pip = if pip && ctx.embed_viewports() {
        action.new_pip = Some(false);
        false
    } else {
        pip
    };
    view.pip = pip;

    let docked_size_id = egui::Id::new("player_docked_video_size");
    let pip_open_size_id = egui::Id::new("player_pip_open_size");
    if pip {
        // Opens at the size the picture had while docked, worked out once
        // when the window opens and then held, since a changed builder size
        // would resize the window again.
        let open_size = ctx.data_mut(|d| {
            d.get_temp(pip_open_size_id).unwrap_or_else(|| {
                let size = pip_open_size(d.get_temp(docked_size_id), player.video_aspect());
                d.insert_temp(pip_open_size_id, size);
                size
            })
        });
        let builder = egui::ViewportBuilder::default()
            .with_title(format!("{} - DVRDesk", now_playing.title))
            .with_app_id("dvrdesk-native")
            .with_inner_size(open_size)
            .with_min_inner_size(PIP_MIN_SIZE)
            // No title bar or border: a border resize is driven by the
            // window manager, which draws a frame at its own size before
            // the app can correct it to the video's shape — visible as
            // flicker along the edges. The window resizes itself from
            // `pip_resize_handles` instead, and moves by dragging the video.
            .with_decorations(false)
            .with_window_level(egui::WindowLevel::AlwaysOnTop);
        // Hand the PIP window what it renders from (see `PipState`), keeping
        // the controls-idle clock in step both ways: a new playback resets
        // the app's, while the window itself bumps the shared one.
        let changed = {
            let mut s = pip_shared.lock().unwrap();
            let changed = s.caption_mode != caption_mode
                || s.skip_ads != skip_ads
                || s.speed != speed
                || s.showing_skip_toast != showing_skip_toast
                || s.show_stats != show_stats
                || s.keep_controls_visible != keep_controls_visible
                || s.player.is_none();
            if *controls_active_since > s.controls_active_since {
                s.controls_active_since = *controls_active_since;
            } else {
                *controls_active_since = s.controls_active_since;
            }
            s.player = Some(player.clone());
            s.now_playing = Some(now_playing.clone());
            s.caption_tracks = caption_tracks.to_vec();
            s.caption_mode = caption_mode;
            s.skip_ads = skip_ads;
            s.speed = speed;
            s.showing_skip_toast = showing_skip_toast;
            s.skip_intervals = skip_intervals;
            s.keybindings = player_keybindings.clone();
            s.diagnostics_enabled = diagnostics_enabled;
            s.show_stats = show_stats;
            s.keep_controls_visible = keep_controls_visible;
            s.thumbs = Some(thumbs.clone());
            changed
        };
        // A paused window has no frames to pick the change up on.
        if changed {
            ctx.request_repaint_of(pip_viewport_id());
        }
        // A deferred viewport repaints on its own, without the main window
        // — which is the point: every video frame repaints only this window.
        // It has to be re-registered every main pass to stay open.
        let shared = pip_shared.clone();
        ctx.show_viewport_deferred(pip_viewport_id(), builder, move |pip_ctx, _class| {
            crate::app::frame_log(pip_ctx, "pip");
            show_pip_window(pip_ctx, &shared);
        });
        // Whatever the window did since the last main pass.
        let from_window = std::mem::take(&mut pip_shared.lock().unwrap().pending);
        if from_window.has_any() {
            // Another pass, once the caller has applied these, so the
            // window gets the result (see `changed` above).
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        action.merge(from_window);
    } else {
        // Forget the last PIP window, so the next pop-out starts fresh.
        ctx.data_mut(|d| {
            d.remove::<egui::Vec2>(pip_open_size_id);
            d.remove::<PipSizing>(egui::Id::new("player_pip_sizing"));
        });
        docked(ctx, &view, &mut action, controls_active_since);
    }

    // With vsync, repainting every frame paces itself to the display. On
    // Wayland vsync is off (see main.rs), so that would spin a CPU core;
    // there mpv's new-frame callback requests repaints for the video, and
    // this only keeps the clock and control auto-hide ticking while paused.
    // The popped-out window ticks itself (`show_pip_window`); the main
    // window just needs a steady pass for its playback bookkeeping (resume
    // saves, captions, commercial skip), which used to ride on video frames.
    if pip {
        ctx.request_repaint_after(PIP_MAIN_TICK);
    } else if crate::ui::wayland_session() {
        ctx.request_repaint_after(Duration::from_millis(250));
    } else {
        ctx.request_repaint();
    }
    action
}

/// How often the main window runs a pass while the video is popped out, for
/// the playback bookkeeping `App::update` does (commercial skip wants it
/// fairly prompt).
const PIP_MAIN_TICK: Duration = Duration::from_millis(500);

/// One pass of the popped-out window: the same body as the docked overlay,
/// drawn in the PIP viewport from `PipState`.
fn show_pip_window(pip_ctx: &egui::Context, shared: &PipShared) {
    let mut guard = shared.lock().unwrap();
    let s = &mut *guard;
    let (Some(player), Some(now_playing), Some(thumbs)) =
        (s.player.as_ref(), s.now_playing.as_ref(), s.thumbs.as_ref())
    else {
        // Between the pop-out ending and egui closing the window.
        return;
    };
    let view = View {
        player,
        now_playing,
        caption_tracks: &s.caption_tracks,
        caption_mode: s.caption_mode,
        skip_ads: s.skip_ads,
        speed: s.speed,
        showing_skip_toast: s.showing_skip_toast,
        skip_intervals: s.skip_intervals,
        player_keybindings: &s.keybindings,
        diagnostics_enabled: s.diagnostics_enabled,
        show_stats: s.show_stats,
        pip: true,
        keep_controls_visible: s.keep_controls_visible,
        thumbs,
    };
    let mut action = PlayerOverlayAction::default();
    snap_pip_to_aspect(pip_ctx, player);
    // The window's own close button docks the video back into the main
    // window; ending playback stays on the close control.
    if pip_ctx.input(|i| i.viewport().close_requested()) {
        action.new_pip = Some(false);
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::none().fill(egui::Color32::BLACK))
        .show(pip_ctx, |ui| {
            let size = ui.available_size();
            body(
                pip_ctx,
                ui,
                size,
                &view,
                &mut action,
                &mut s.controls_active_since,
            );
        });
    // Clock and control auto-hide ticks. Video frames come from mpv's
    // callback, which targets this viewport while it's open.
    if crate::ui::wayland_session() {
        pip_ctx.request_repaint_after(Duration::from_millis(250));
    } else {
        pip_ctx.request_repaint();
    }
    // mpv's repaint requests can start targeting this viewport before egui
    // has created it, and egui drops requests for unknown viewports. A
    // follow-up pass while the window is new makes sure mpv's frame gets
    // rendered, so its next update callback lands here.
    if pip_ctx.cumulative_pass_nr() < 2 {
        pip_ctx.request_repaint();
    }
    let acted = action.has_any();
    s.pending.merge(action);
    drop(guard);
    if acted {
        // The main window applies it (it owns the state), then pushes the
        // result back into `PipState` and repaints this window.
        pip_ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

/// Resize bookkeeping for `snap_pip_to_aspect`, kept in egui's temp memory
/// since it only matters while the PIP window exists.
#[derive(Clone, Default)]
struct PipSizing {
    /// The window size seen last frame.
    last_size: Option<egui::Vec2>,
    /// The last size this code asked for — seeing it come back is our own
    /// correction landing, not the user resizing.
    requested: Option<egui::Vec2>,
    /// The last size that came from the user's resize (the window manager)
    /// rather than from us, and when. Drag direction is judged against it.
    last_external: Option<(egui::Vec2, Instant)>,
    snapped_aspect: Option<f32>,
}

/// Within this many points two window sizes count as the same — sizes are
/// rounded to whole physical pixels on the way through the window manager.
const SIZE_SLOP: f32 = 1.5;

/// External resizes closer together than this are one continuous drag.
const DRAG_GAP: Duration = Duration::from_millis(500);

fn same_size(a: egui::Vec2, b: egui::Vec2) -> bool {
    (a.x - b.x).abs() <= SIZE_SLOP && (a.y - b.y).abs() <= SIZE_SLOP
}

/// Keeps the PIP window at the video's aspect ratio: it adopts the video's
/// shape as soon as mpv knows it (and again whenever a video with a
/// different shape starts). The app's own resize handles already keep the
/// shape; this also corrects resizes it doesn't drive (keyboard resize from
/// the window menu, say) on the next frame, keeping the edge being dragged
/// — winit can't lock a window's aspect ratio.
fn snap_pip_to_aspect(ctx: &egui::Context, player: &Player) {
    let Some(aspect) = player.video_aspect() else {
        return;
    };
    let (maximized, fullscreen) = ctx.input(|i| {
        let vp = i.viewport();
        (
            vp.maximized.unwrap_or(false),
            vp.fullscreen.unwrap_or(false),
        )
    });
    if maximized || fullscreen {
        return;
    }
    // Not `viewport().inner_rect`: that needs the window's position, which
    // Wayland never reports, so it's always `None` there.
    let size = ctx.screen_rect().size();

    let id = egui::Id::new("player_pip_sizing");
    let mut state: PipSizing = ctx.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    let now = Instant::now();
    let prev = state.last_size.replace(size);

    let target = if state.snapped_aspect != Some(aspect) {
        state.snapped_aspect = Some(aspect);
        Some(egui::vec2(size.x, size.x / aspect))
    } else if prev.is_some_and(|p| same_size(p, size))
        || state.requested.is_some_and(|r| same_size(r, size))
    {
        // Unchanged, or our own correction arriving.
        None
    } else {
        // The user resized. During a drag the window manager sends sizes
        // computed from the drag's starting size plus the pointer's
        // movement, so the edge being dragged is found by comparing with
        // its previous size — not our corrected one, whose other edge it
        // never sees. A drag's first step compares with the size before it.
        let reference = match state.last_external {
            Some((ext, at)) if now.duration_since(at) < DRAG_GAP => ext,
            _ => prev.unwrap_or(size),
        };
        state.last_external = Some((size, now));
        let dw = (size.x - reference.x).abs() / reference.x.max(1.0);
        let dh = (size.y - reference.y).abs() / reference.y.max(1.0);
        Some(if dh > dw {
            egui::vec2(size.y * aspect, size.y)
        } else {
            egui::vec2(size.x, size.x / aspect)
        })
    };

    ctx.data_mut(|d| d.insert_temp(id, state));
    if let Some(target) = target {
        request_pip_size(ctx, target);
    }
}

/// Width of the invisible resize grab zones along the PIP window's edges.
const PIP_HANDLE: f32 = 8.0;

#[derive(Clone, Copy)]
enum PipEdge {
    Right,
    Bottom,
    Corner,
}

/// The window size closest to `suggested` that has the video's shape. An
/// edge drag follows that edge; a corner drag takes the nearest point on
/// the line of correctly shaped sizes. Scaled up as needed to stay at or
/// above the PIP window's minimum size.
fn fit_aspect(suggested: egui::Vec2, aspect: f32, edge: PipEdge) -> egui::Vec2 {
    let fitted = match edge {
        PipEdge::Right => egui::vec2(suggested.x, suggested.x / aspect),
        PipEdge::Bottom => egui::vec2(suggested.y * aspect, suggested.y),
        PipEdge::Corner => {
            // Sizes with the video's shape lie on (aspect, 1) * t.
            let t = (suggested.x * aspect + suggested.y) / (aspect * aspect + 1.0);
            egui::vec2(t * aspect, t)
        }
    };
    let scale = (PIP_MIN_SIZE[0] / fitted.x)
        .max(PIP_MIN_SIZE[1] / fitted.y)
        .max(1.0);
    fitted * scale
}

/// The PIP window's own resizing: the pointer's position during a drag is
/// only a suggestion, and the window is set to the nearest size with the
/// video's shape — so no frame is ever drawn at a wrong-shaped size. Right,
/// bottom and bottom-right only: growing from the left or top edge means
/// moving the window too, which Wayland doesn't let an app do.
fn pip_resize_handles(ctx: &egui::Context, ui: &mut egui::Ui, rect: egui::Rect, player: &Player) {
    let Some(aspect) = player.video_aspect() else {
        return;
    };
    let (maximized, fullscreen) = ctx.input(|i| {
        let vp = i.viewport();
        (
            vp.maximized.unwrap_or(false),
            vp.fullscreen.unwrap_or(false),
        )
    });
    if maximized || fullscreen {
        return;
    }

    let h = PIP_HANDLE;
    let zones = [
        (
            PipEdge::Right,
            egui::Rect::from_min_max(
                egui::pos2(rect.right() - h, rect.top()),
                egui::pos2(rect.right(), rect.bottom() - h),
            ),
            egui::CursorIcon::ResizeEast,
        ),
        (
            PipEdge::Bottom,
            egui::Rect::from_min_max(
                egui::pos2(rect.left(), rect.bottom() - h),
                egui::pos2(rect.right() - h, rect.bottom()),
            ),
            egui::CursorIcon::ResizeSouth,
        ),
        (
            PipEdge::Corner,
            egui::Rect::from_min_max(
                rect.right_bottom() - egui::vec2(2.0 * h, 2.0 * h),
                rect.right_bottom(),
            ),
            egui::CursorIcon::ResizeSouthEast,
        ),
    ];
    let grab_id = egui::Id::new("player_pip_resize_grab");
    for (i, (edge, zone, cursor)) in zones.into_iter().enumerate() {
        let response = ui.interact(
            zone,
            egui::Id::new(("player_pip_resize", i)),
            egui::Sense::drag(),
        );
        if response.hovered() || response.dragged() {
            ctx.set_cursor_icon(cursor);
        }
        let Some(pointer) = response.interact_pointer_pos() else {
            continue;
        };
        // Window coordinates start at its top-left corner, which stays put
        // as it resizes; the grab offset keeps the edge under the pointer
        // where it was grabbed instead of jumping to the pointer itself.
        let pointer = pointer - rect.min;
        if response.drag_started() {
            let offset = rect.size() - pointer;
            ctx.data_mut(|d| d.insert_temp(grab_id, offset));
        }
        if response.dragged() {
            let offset: egui::Vec2 = ctx.data_mut(|d| d.get_temp(grab_id)).unwrap_or_default();
            let target = fit_aspect(pointer + offset, aspect, edge);
            request_pip_size(ctx, target);
        }
    }
}

/// Resizes the PIP window, recording the request so `snap_pip_to_aspect`
/// recognizes the resulting size as ours rather than a user resize.
fn request_pip_size(ctx: &egui::Context, target: egui::Vec2) {
    if same_size(target, ctx.screen_rect().size()) {
        return;
    }
    let id = egui::Id::new("player_pip_sizing");
    let mut state: PipSizing = ctx.data_mut(|d| d.get_temp(id)).unwrap_or_default();
    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(target));
    state.requested = Some(target);
    ctx.data_mut(|d| d.insert_temp(id, state));
}

/// The overlay covering the whole main window.
fn docked(
    ctx: &egui::Context,
    view: &View,
    action: &mut PlayerOverlayAction,
    controls_active_since: &mut Instant,
) {
    let screen_rect = ctx.screen_rect();
    egui::Area::new(egui::Id::new("player_overlay"))
        .fixed_pos(screen_rect.min)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            body(
                ctx,
                ui,
                screen_rect.size(),
                view,
                action,
                controls_active_since,
            );
        });
}

/// Height of the scrim and control band along the top edge.
const TOP_BAND_H: f32 = 96.0;
/// Top band height in Compact windows (smaller title, tighter band).
const TOP_BAND_H_COMPACT: f32 = 64.0;
/// Height of the scrim and control band along the bottom edge.
const BOTTOM_BAND_H: f32 = 120.0;
/// How long a lone click waits for a second one before it counts as a
/// pause toggle (egui's double-click window).
const DOUBLE_CLICK_WAIT: Duration = Duration::from_millis(300);

/// Where everything goes inside the player's viewport. The video always
/// fills the whole viewport; the bands are only places for controls to
/// float over it, so showing or hiding them can never resize the picture.
#[derive(Clone, Copy, Debug, PartialEq)]
struct HudLayout {
    video: egui::Rect,
    top: egui::Rect,
    bottom: egui::Rect,
}

#[cfg(test)]
fn hud_layout(viewport: egui::Rect) -> HudLayout {
    hud_layout_for(viewport, false)
}

fn hud_layout_for(viewport: egui::Rect, compact: bool) -> HudLayout {
    let h = viewport.height();
    let top_h = (if compact {
        TOP_BAND_H_COMPACT
    } else {
        TOP_BAND_H
    })
    .min(h * 0.35);
    let bottom_h = BOTTOM_BAND_H.min(h * 0.5);
    HudLayout {
        video: viewport,
        top: egui::Rect::from_min_size(viewport.min, egui::vec2(viewport.width(), top_h)),
        bottom: egui::Rect::from_min_max(
            egui::pos2(viewport.left(), viewport.bottom() - bottom_h),
            viewport.right_bottom(),
        ),
    }
}

/// Vertical gradient between two black alphas, `from` at the top of `rect`.
fn scrim(painter: &egui::Painter, rect: egui::Rect, from: u8, to: u8) {
    let (top, bottom) = (
        egui::Color32::from_black_alpha(from),
        egui::Color32::from_black_alpha(to),
    );
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), top);
    mesh.colored_vertex(rect.right_top(), top);
    mesh.colored_vertex(rect.right_bottom(), bottom);
    mesh.colored_vertex(rect.left_bottom(), bottom);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    painter.add(egui::Shape::mesh(mesh));
}

fn hud_white(alpha: u8) -> egui::Color32 {
    egui::Color32::from_white_alpha(alpha)
}

/// A flat control for the HUD: light glyph (and optional label) on the
/// video, with a faint fill on hover. Drawn in `rect`, whatever theme the
/// app is in, because it always sits on dark video and scrim.
struct HudButton<'a> {
    salt: &'a str,
    glyph: &'a str,
    label: Option<&'a str>,
    /// Label before the glyph instead of after it.
    label_first: bool,
    tooltip: &'a str,
    tint: Option<egui::Color32>,
}

impl<'a> HudButton<'a> {
    fn new(salt: &'a str, glyph: &'a str, tooltip: &'a str) -> Self {
        Self {
            salt,
            glyph,
            label: None,
            label_first: false,
            tooltip,
            tint: None,
        }
    }

    fn label(mut self, label: &'a str) -> Self {
        self.label = Some(label);
        self
    }

    fn label_first(mut self) -> Self {
        self.label_first = true;
        self
    }

    fn tint(mut self, on: bool, color: egui::Color32) -> Self {
        self.tint = on.then_some(color);
        self
    }

    fn galleys(
        &self,
        ui: &egui::Ui,
    ) -> (
        std::sync::Arc<egui::Galley>,
        Option<std::sync::Arc<egui::Galley>>,
    ) {
        let color = self.tint.unwrap_or(egui::Color32::WHITE);
        let glyph = ui.painter().layout_no_wrap(
            self.glyph.to_string(),
            egui::FontId::proportional(18.0),
            color,
        );
        let label = self.label.map(|t| {
            ui.painter()
                .layout_no_wrap(t.to_string(), egui::FontId::proportional(13.0), color)
        });
        (glyph, label)
    }

    fn width(&self, ui: &egui::Ui) -> f32 {
        let (g, l) = self.galleys(ui);
        (g.size().x + l.map_or(0.0, |l| l.size().x + 4.0) + 16.0).max(32.0)
    }

    fn show(&self, ui: &mut egui::Ui, rect: egui::Rect) -> egui::Response {
        let resp = ui.interact(
            rect,
            ui.id().with(("hud_button", self.salt)),
            egui::Sense::click(),
        );
        resp.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Button, true, self.tooltip)
        });
        if ui.is_rect_visible(rect) {
            if resp.hovered() || resp.has_focus() {
                let alpha = if resp.is_pointer_button_down_on() {
                    64
                } else {
                    36
                };
                ui.painter()
                    .rect_filled(rect, theme::small_radius(), hud_white(alpha));
            }
            let (glyph, label) = self.galleys(ui);
            let total = glyph.size().x + label.as_ref().map_or(0.0, |l| l.size().x + 4.0);
            let mut x = rect.center().x - total / 2.0;
            let mut parts = vec![glyph];
            if let Some(l) = label {
                if self.label_first {
                    parts.insert(0, l);
                } else {
                    parts.push(l);
                }
            }
            for g in parts {
                let pos = egui::pos2(x, rect.center().y - g.size().y / 2.0);
                x += g.size().x + 4.0;
                ui.painter().galley(pos, g, egui::Color32::WHITE);
            }
        }
        let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
        if ui.ctx().memory(|m| m.any_popup_open()) {
            resp
        } else {
            resp.on_hover_text(self.tooltip)
        }
    }
}

/// Opens `add_contents` as a menu above `resp` when it's clicked.
fn hud_menu(
    ui: &egui::Ui,
    id: egui::Id,
    resp: &egui::Response,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    if resp.clicked() {
        ui.ctx().memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup::popup_above_or_below_widget(
        ui,
        id,
        resp,
        egui::AboveOrBelow::Above,
        egui::popup::PopupCloseBehavior::CloseOnClick,
        |ui| {
            ui.set_min_width(140.0);
            add_contents(ui);
        },
    );
}

/// Controls, scrubber and video, filling `size`. `ctx` is whichever
/// viewport this is drawn in — input (shortcuts, pointer activity) is read
/// per viewport, so while popped out only keys pressed in the PIP window
/// drive playback, and typing in the main window's search box doesn't.
fn body(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    size: egui::Vec2,
    view: &View,
    action: &mut PlayerOverlayAction,
    controls_active_since: &mut Instant,
) {
    let p = theme::palette();
    let ad_blocks = commercial_skip::ad_blocks(&view.now_playing.commercials);

    // Any pointer activity resets the idle clock — checked globally (not
    // scoped to a particular widget) since the whole point is "the user is
    // still around," not "the user is touching this specific control."
    // Movement is read from the per-frame position delta rather than
    // `is_moving()`: that one needs a smoothed velocity built from several
    // samples within 0.1s, which ordinary movement over the video often
    // never produces, so the controls only came back on a click.
    let pointer_active = ctx.input(|i| {
        i.pointer.delta() != egui::Vec2::ZERO
            || i.pointer.motion().is_some_and(|m| m != egui::Vec2::ZERO)
            || i.pointer.any_click()
            || i.pointer.any_pressed()
    });
    if pointer_active {
        *controls_active_since = Instant::now();
    }
    // Sampled before any popup gets the chance to close this frame.
    let popup_open = ctx.memory(|m| m.any_popup_open());

    // Keyboard shortcuts, checked once per frame regardless of which widget
    // has focus — matches the old app's onPlayerKeyDown, which listened
    // globally while the player was open rather than requiring the video
    // element itself to be focused.
    //
    // Only *reads* the keys inside `ctx.input`: that closure holds egui's
    // context lock, and mpv calls made under it could deadlock — mpv's
    // core can be waiting on a thread that's itself waiting for that lock.
    let player = view.player;
    let skip_intervals = view.skip_intervals;
    let kb = view.player_keybindings;
    let [skip_forward, skip_back, fast_forward, fast_reverse, play_pause, close] =
        ctx.input(|input| {
            [
                &kb.skip_forward,
                &kb.skip_back,
                &kb.fast_forward,
                &kb.fast_reverse,
                &kb.play_pause,
                &kb.close,
            ]
            .map(|keys| keybindings::any_pressed(input, keys))
        });
    if skip_forward || skip_back || fast_forward || fast_reverse {
        let pos = player.position_secs().unwrap_or(0.0);
        let dur = player.duration_secs().unwrap_or(f64::MAX);
        if skip_forward {
            player.seek((pos + skip_intervals.skip_forward as f64).min(dur));
        }
        if skip_back {
            player.seek((pos - skip_intervals.skip_back as f64).max(0.0));
        }
        if fast_forward {
            player.seek((pos + skip_intervals.fast_forward as f64).min(dur));
        }
        if fast_reverse {
            player.seek((pos - skip_intervals.fast_reverse as f64).max(0.0));
        }
    }
    if play_pause {
        player.set_pause(!player.paused());
    }
    // Extra keys: `f` toggles fullscreen, `c` cycles captions. Text events,
    // so they work on any layout; skipped while a text field has focus or
    // when the user has bound that letter to something in Settings.
    if !ctx.wants_keyboard_input() {
        let bound = |letter: &str| {
            [
                &kb.skip_forward,
                &kb.skip_back,
                &kb.fast_forward,
                &kb.fast_reverse,
                &kb.play_pause,
                &kb.close,
            ]
            .iter()
            .any(|keys| keys.iter().any(|k| k.eq_ignore_ascii_case(letter)))
        };
        let (fkey, ckey) = (!bound("f"), !bound("c"));
        let (fs, cc) = ctx.input_mut(|i| {
            let held = i.modifiers;
            if held.ctrl || held.alt || held.command {
                return (false, false);
            }
            let (mut fs, mut cc) = (false, false);
            i.events.retain(|e| match e {
                egui::Event::Text(t) if fkey && t == "f" => {
                    fs = true;
                    false
                }
                egui::Event::Text(t) if ckey && t == "c" => {
                    cc = true;
                    false
                }
                _ => true,
            });
            (fs, cc)
        });
        if fs {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if cc {
            // Off -> each available track kind -> Off.
            let has = |k: CaptionKind| view.caption_tracks.iter().any(|t| t.kind == k);
            let mut order = vec![CaptionMode::Off];
            if has(CaptionKind::Broadcast) {
                order.push(CaptionMode::Broadcast);
            }
            if has(CaptionKind::PyCaptions) {
                order.push(CaptionMode::PyCaptions);
            }
            if order.len() > 1 {
                let at = order
                    .iter()
                    .position(|m| *m == view.caption_mode)
                    .unwrap_or(0);
                action.new_caption_mode = Some(order[(at + 1) % order.len()]);
            }
        }
    }
    if close {
        action.close = true;
    }

    // The video is the whole viewport, always; the HUD floats over it.
    let sense = if view.pip {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::click()
    };
    let (viewport, video) = ui.allocate_exact_size(size, sense);
    let compact = super::layout::width_class(ctx) == super::layout::WidthClass::Compact;
    let layout = hud_layout_for(viewport, compact);

    let pointer = ctx.input(|i| i.pointer.latest_pos());
    let over_band =
        pointer.is_some_and(|pos| layout.top.contains(pos) || layout.bottom.contains(pos));
    let wanted = view.keep_controls_visible
        || controls_active_since.elapsed() < CONTROLS_HIDE_DELAY
        || player.paused()
        || over_band
        || popup_open;
    let fade =
        ctx.animate_bool_with_time(egui::Id::new(("player_hud_fade", view.pip)), wanted, 0.15);

    ui.painter()
        .rect_filled(layout.video, 0.0, egui::Color32::BLACK);
    ui.painter()
        .add(crate::player::paint_callback(player, layout.video, ctx));

    if view.pip {
        // Stand-ins for the missing title bar. `drag_started` only fires
        // once the pointer moves past egui's drag threshold, so a plain
        // double-click never hands the pointer to the window manager.
        if video.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if video.double_clicked() {
            let fullscreen = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
    } else {
        // The PIP window opens at this size (see `show`).
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("player_docked_video_size"),
                layout.video.size(),
            )
        });
        // A click pauses, a double-click goes fullscreen. The double-click's
        // first click must not pause, so a lone click waits out the
        // double-click window before it counts.
        let pending_id = egui::Id::new("player_pending_click");
        if video.double_clicked() {
            ctx.data_mut(|d| d.remove::<Instant>(pending_id));
            let fullscreen = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        } else if video.clicked() && !popup_open {
            ctx.data_mut(|d| d.insert_temp(pending_id, Instant::now()));
        }
        if let Some(at) = ctx.data(|d| d.get_temp::<Instant>(pending_id)) {
            if at.elapsed() >= DOUBLE_CLICK_WAIT {
                ctx.data_mut(|d| d.remove::<Instant>(pending_id));
                player.set_pause(!player.paused());
            } else {
                ctx.request_repaint_after(DOUBLE_CLICK_WAIT - at.elapsed());
            }
        }
        if fade <= 0.0 && video.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }
    }

    if fade > 0.0 {
        let mut top = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(layout.top)
                .id_salt("player_hud_top"),
        );
        top.set_opacity(fade);
        top_band(&mut top, layout.top, view, action);

        let mut bottom = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(layout.bottom)
                .id_salt("player_hud_bottom"),
        );
        bottom.set_opacity(fade);
        bottom_band(ctx, &mut bottom, layout.bottom, view, &ad_blocks, action);
    }

    if view.pip {
        // Last, so the handles win over the video's move-drag beneath them.
        pip_resize_handles(ctx, ui, layout.video, view.player);
    }

    if view.diagnostics_enabled && view.show_stats {
        stats_overlay(ctx, view, &p, layout);
    }
}

/// Title, live pill and close button over a fading scrim.
fn top_band(ui: &mut egui::Ui, band: egui::Rect, view: &View, action: &mut PlayerOverlayAction) {
    let p = theme::palette();
    scrim(ui.painter(), band, 179, 0);
    let compact = super::layout::width_class(ui.ctx()) == super::layout::WidthClass::Compact;
    let pad = if view.pip || compact { 8.0 } else { 20.0 };
    let inner = band.shrink2(egui::vec2(pad, if compact { 6.0 } else { 10.0 }));

    let close = egui::Rect::from_min_size(
        egui::pos2(inner.right() - 32.0, inner.top()),
        egui::vec2(32.0, 32.0),
    );
    if HudButton::new("close", icon::CLOSE, "Close")
        .show(ui, close)
        .clicked()
    {
        action.close = true;
    }

    let left = egui::Rect::from_min_max(inner.min, egui::pos2(close.left() - 12.0, inner.bottom()));
    let np = view.now_playing;
    let subtitle = match np.recording_kind {
        Some(crate::state::now_playing::RecordingKind::Episode) => Some("Episode"),
        Some(crate::state::now_playing::RecordingKind::Movie) => Some("Movie"),
        None => None,
    };
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(left)
            .layout(egui::Layout::top_down(egui::Align::Min)),
        |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.horizontal(|ui| {
                if !view.pip {
                    let reserve = if np.live { 64.0 } else { 0.0 };
                    ui.scope(|ui| {
                        ui.set_max_width((left.width() - reserve).max(40.0));
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&np.title)
                                    .font(theme::bold(if compact { 16.0 } else { 22.0 }))
                                    .color(egui::Color32::WHITE),
                            )
                            .truncate(),
                        );
                    });
                }
                if np.live {
                    kit::pill(ui, "Live", p.danger);
                }
            });
            if !view.pip {
                if let Some(text) = subtitle {
                    ui.label(egui::RichText::new(text).size(13.0).color(hud_white(200)));
                }
            }
        },
    );
}

/// "LIVE" above the right end of the timeline, for a recording still in
/// progress that playback trails: jumps to the live edge. Hidden once
/// caught up, where the right-hand time already reads LIVE.
fn live_button(ui: &mut egui::Ui, timeline: egui::Rect, lag: LiveLag, player: &Player) {
    if lag.at_live() {
        return;
    }
    let font = egui::FontId::new(12.0, egui::FontFamily::Proportional);
    let galley = ui
        .painter()
        .layout_no_wrap("LIVE".to_string(), font, egui::Color32::WHITE);
    let size = galley.size() + egui::vec2(16.0, 8.0);
    let rect = egui::Rect::from_min_size(
        egui::pos2(timeline.right() - size.x, timeline.top() - size.y - 4.0),
        size,
    );
    let resp = ui
        .interact(rect, ui.id().with("hud_live_button"), egui::Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("{} behind. Jump to live.", fmt_secs(lag.secs)));
    let fill = if resp.is_pointer_button_down_on() {
        hud_white(80)
    } else if resp.hovered() {
        hud_white(56)
    } else {
        egui::Color32::from_black_alpha(140)
    };
    ui.painter().rect_filled(rect, theme::small_radius(), fill);
    ui.painter().galley_with_override_text_color(
        rect.center() - galley.size() / 2.0,
        galley,
        hud_white(230),
    );
    if resp.clicked() {
        jump_to_live(player, lag.edge);
    }
}

/// Seeks an in-progress recording to just short of its live edge — never
/// past what mpv has loaded, which can trail the wall-clock estimate.
fn jump_to_live(player: &Player, edge: f64) {
    player.seek(clamp_to_loaded(
        player,
        (edge - LIVE_EDGE_MARGIN_SECS).max(0.0),
    ));
}

/// For an in-progress recording the timeline runs to the wall-clock live
/// edge, which can sit past what mpv has loaded; seeks stop short of that.
fn clamp_to_loaded(player: &Player, target: f64) -> f64 {
    match player.duration_secs().filter(|d| *d > 0.0) {
        Some(dur) => target.min((dur - LIVE_EDGE_MARGIN_SECS).max(0.0)),
        None => target,
    }
}

/// Where playback sits against an in-progress recording's live edge.
fn live_lag(view: &View, pos: f64) -> Option<LiveLag> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    view.now_playing.in_progress?.lag(now, pos)
}

/// How far short of the live edge "jump to live" lands, leaving the next
/// HLS segments time to appear before playback reaches them.
const LIVE_EDGE_MARGIN_SECS: f64 = 10.0;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RightItem {
    Captions,
    Speed,
    SkipAds,
    More,
    Pip,
    Pin,
    Fullscreen,
}

/// Scrubber row and transport row over a fading scrim.
fn bottom_band(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    band: egui::Rect,
    view: &View,
    ad_blocks: &[(f64, f64)],
    action: &mut PlayerOverlayAction,
) {
    let p = theme::palette();
    let player = view.player;
    scrim(ui.painter(), band, 0, 204);

    let compact = view.pip;
    let inner = band.shrink2(egui::vec2(
        if compact { 10.0 } else { 20.0 },
        if compact { 6.0 } else { 10.0 },
    ));
    let row_h = if compact { 32.0 } else { 44.0 };
    let row2 = egui::Rect::from_min_max(
        egui::pos2(inner.left(), inner.bottom() - row_h),
        inner.right_bottom(),
    );
    let row1 = egui::Rect::from_min_max(
        egui::pos2(inner.left(), row2.top() - 26.0),
        egui::pos2(inner.right(), row2.top() - 6.0),
    );

    let pos = player.position_secs().unwrap_or(0.0);
    let dur = player.duration_secs().unwrap_or(0.0);

    // Row 1: elapsed | scrubber | duration. For a recording still in
    // progress the timeline runs to the live edge instead, and the right
    // label says how far behind it playback is.
    let lag = live_lag(view, pos);
    if lag.is_some() {
        // The edge moves on even while paused, with nothing else repainting.
        ctx.request_repaint_after(Duration::from_secs(1));
    }
    let span = lag.map_or(dur, |l| l.edge.max(dur).max(pos));
    if span > 0.0 {
        let font = egui::FontId::monospace(13.0);
        let time_w = ui
            .painter()
            .layout_no_wrap(
                if span >= 3600.0 {
                    "-00:00:00"
                } else {
                    "-00:00"
                }
                .to_string(),
                font.clone(),
                egui::Color32::WHITE,
            )
            .size()
            .x;
        ui.painter().text(
            row1.left_center(),
            egui::Align2::LEFT_CENTER,
            fmt_secs(pos),
            font.clone(),
            hud_white(230),
        );
        let right = egui::Rect::from_min_max(
            egui::pos2(row1.right() - time_w, row1.top()),
            row1.right_bottom(),
        );
        match lag {
            None => {
                ui.painter().text(
                    right.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    fmt_secs(dur),
                    font,
                    hud_white(230),
                );
            }
            Some(lag) => {
                let (text, color, tip) = if lag.at_live() {
                    (
                        "LIVE".to_string(),
                        p.danger,
                        "Watching live. Still recording.".to_string(),
                    )
                } else {
                    (
                        format!("-{}", fmt_secs(lag.secs)),
                        p.warn,
                        format!("{} behind live. Click to jump to live.", fmt_secs(lag.secs)),
                    )
                };
                let resp = ui
                    .interact(right, ui.id().with("hud_live_edge"), egui::Sense::click())
                    .on_hover_text(tip);
                let resp = if lag.at_live() {
                    resp
                } else {
                    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                };
                let color = if resp.hovered() && !lag.at_live() {
                    crate::theme::mix(color, egui::Color32::WHITE, 0.25)
                } else {
                    color
                };
                ui.painter().text(
                    right.right_center(),
                    egui::Align2::RIGHT_CENTER,
                    text,
                    font,
                    color,
                );
                if resp.clicked() && !lag.at_live() {
                    jump_to_live(player, lag.edge);
                }
            }
        }
        let bar = egui::Rect::from_min_max(
            egui::pos2(row1.left() + time_w + 12.0, row1.top()),
            egui::pos2(right.left() - 12.0, row1.bottom()),
        );
        if bar.width() > 20.0 {
            scrubber(ctx, ui, bar, view, pos, span, lag, ad_blocks);
        }
        if let Some(lag) = lag {
            live_button(ui, row1, lag, player);
        }
    }

    // Row 2, right cluster: placed from the right edge while it fits.
    let has_captions = view
        .caption_tracks
        .iter()
        .any(|t| matches!(t.kind, CaptionKind::PyCaptions | CaptionKind::Broadcast));
    let is_fullscreen = ctx.input(|i| i.viewport().fullscreen).unwrap_or(false);
    let pip_tooltip = match (view.pip, crate::ui::always_on_top_hint()) {
        (true, _) => "Dock to the main window".to_string(),
        (false, Some(hint)) => format!("Picture in picture\n\n{hint}"),
        (false, None) => "Picture in picture".to_string(),
    };
    let speed_text = speed_label(view.speed);
    let captions_tooltip = format!(
        "Captions: {}",
        match view.caption_mode {
            CaptionMode::Off => "off",
            CaptionMode::PyCaptions => "Py-Captions",
            CaptionMode::Broadcast => "broadcast",
        }
    );
    let button_for = |item: RightItem| -> HudButton {
        match item {
            RightItem::Captions => HudButton::new("captions", icon::CAPTIONS, &captions_tooltip)
                .tint(view.caption_mode != CaptionMode::Off, p.accent),
            RightItem::Speed => {
                HudButton::new("speed", icon::SPEED, "Playback speed").label(&speed_text)
            }
            RightItem::SkipAds => HudButton::new(
                "skip_ads",
                icon::SKIP_ADS,
                if view.skip_ads {
                    "Skip commercials: on"
                } else {
                    "Skip commercials: off"
                },
            )
            .tint(view.skip_ads, p.accent),
            RightItem::More => HudButton::new("more", icon::MORE, "More"),
            RightItem::Pip => HudButton::new(
                "pip",
                if view.pip { icon::DOCK } else { icon::PIP },
                &pip_tooltip,
            ),
            RightItem::Pin => HudButton::new(
                "pin",
                if view.keep_controls_visible {
                    icon::PIN
                } else {
                    icon::PIN_OFF
                },
                if view.keep_controls_visible {
                    "Unpin controls"
                } else {
                    "Pin controls (keep them showing when the pointer is idle)"
                },
            )
            .tint(view.keep_controls_visible, p.accent),
            RightItem::Fullscreen => HudButton::new(
                "fullscreen",
                if is_fullscreen {
                    icon::FULLSCREEN_EXIT
                } else {
                    icon::FULLSCREEN
                },
                if is_fullscreen {
                    "Exit fullscreen"
                } else {
                    "Fullscreen"
                },
            ),
        }
    };

    // Highest priority first; whatever doesn't fit on the left is dropped.
    let mut items = vec![RightItem::Fullscreen, RightItem::Pip, RightItem::Pin];
    if view.diagnostics_enabled {
        items.push(RightItem::More);
    }
    if !ad_blocks.is_empty() {
        items.push(RightItem::SkipAds);
    }
    if !view.now_playing.live {
        items.push(RightItem::Speed);
    }
    if has_captions {
        items.push(RightItem::Captions);
    }
    let play_d = if compact { 32.0 } else { 44.0 };
    let left_limit = inner.left() + play_d + 8.0;
    let mut x = inner.right();
    let mut placed: Vec<(RightItem, egui::Rect)> = Vec::new();
    for item in items {
        let w = button_for(item).width(ui);
        if x - w < left_limit {
            break;
        }
        let rect = egui::Rect::from_min_size(
            egui::pos2(x - w, row2.center().y - 16.0),
            egui::vec2(w, 32.0),
        );
        x = rect.left() - 2.0;
        placed.push((item, rect));
    }
    let cluster_left = x;

    // Transport: centered when it fits beside the right cluster, else to
    // the left edge, else the play button alone.
    let skip_back_label = view.skip_intervals.skip_back.to_string();
    let skip_fwd_label = view.skip_intervals.skip_forward.to_string();
    let back = HudButton::new("skip_back", icon::SKIP_BACK, "Skip back").label(&skip_back_label);
    let fwd = HudButton::new("skip_fwd", icon::SKIP_FORWARD, "Skip forward")
        .label(&skip_fwd_label)
        .label_first();
    let (back_w, fwd_w) = (back.width(ui).max(56.0), fwd.width(ui).max(56.0));
    let gap = 12.0;
    let full_w = back_w + gap + play_d + gap + fwd_w;
    let centered_left = inner.center().x - full_w / 2.0;
    let (start_x, full) = if centered_left + full_w <= cluster_left - 8.0 {
        (centered_left, true)
    } else if inner.left() + full_w <= cluster_left - 8.0 {
        (inner.left(), true)
    } else {
        (inner.left(), false)
    };
    let cy = row2.center().y;
    let mut cursor = start_x;
    if full {
        let r = egui::Rect::from_min_size(egui::pos2(cursor, cy - 16.0), egui::vec2(back_w, 32.0));
        if back.show(ui, r).clicked() {
            let pos = player.position_secs().unwrap_or(0.0);
            player.seek((pos - view.skip_intervals.skip_back as f64).max(0.0));
        }
        cursor += back_w + gap;
    }
    let play_rect = egui::Rect::from_min_size(
        egui::pos2(cursor, cy - play_d / 2.0),
        egui::vec2(play_d, play_d),
    );
    let paused = player.paused();
    let play = ui.interact(play_rect, ui.id().with("hud_play"), egui::Sense::click());
    let tooltip = if paused { "Play" } else { "Pause" };
    play.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tooltip));
    let fill = if play.is_pointer_button_down_on() {
        crate::theme::mix(p.accent, egui::Color32::BLACK, 0.2)
    } else if play.hovered() {
        crate::theme::mix(p.accent, egui::Color32::WHITE, 0.15)
    } else {
        p.accent
    };
    ui.painter()
        .circle_filled(play_rect.center(), play_d / 2.0, fill);
    ui.painter().text(
        play_rect.center(),
        egui::Align2::CENTER_CENTER,
        if paused { icon::PLAY } else { icon::PAUSE },
        egui::FontId::proportional(if compact { 18.0 } else { 24.0 }),
        p.on_accent,
    );
    if play
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tooltip)
        .clicked()
    {
        player.set_pause(!paused);
    }
    cursor += play_d + gap;
    if full {
        let r = egui::Rect::from_min_size(egui::pos2(cursor, cy - 16.0), egui::vec2(fwd_w, 32.0));
        if fwd.show(ui, r).clicked() {
            let pos = player.position_secs().unwrap_or(0.0);
            let dur = player.duration_secs().unwrap_or(f64::MAX);
            player.seek((pos + view.skip_intervals.skip_forward as f64).min(dur));
        }
    }

    // The commercial-skip notice sits left of the transport, or above the
    // scrubber when the transport leaves no room there.
    if view.showing_skip_toast {
        let room = start_x - inner.left();
        let r = if room >= 170.0 {
            egui::Rect::from_min_size(
                egui::pos2(inner.left(), cy - 12.0),
                egui::vec2(room - 8.0, 24.0),
            )
        } else {
            egui::Rect::from_min_size(
                egui::pos2(inner.left(), row1.top() - 26.0),
                egui::vec2(200.0, 24.0),
            )
        };
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                kit::pill(ui, "Skipping commercial", p.warn);
            },
        );
    }

    // Menus and plain toggles on the right.
    for (item, rect) in placed {
        let button = button_for(item);
        let resp = button.show(ui, rect);
        let menu_id = ui.id().with(("hud_menu", item));
        match item {
            RightItem::Captions => hud_menu(ui, menu_id, &resp, |ui| {
                let has_py = view
                    .caption_tracks
                    .iter()
                    .any(|t| t.kind == CaptionKind::PyCaptions);
                let has_broadcast = view
                    .caption_tracks
                    .iter()
                    .any(|t| t.kind == CaptionKind::Broadcast);
                if ui
                    .selectable_label(view.caption_mode == CaptionMode::Off, "Off")
                    .clicked()
                {
                    action.new_caption_mode = Some(CaptionMode::Off);
                }
                if has_broadcast
                    && ui
                        .selectable_label(view.caption_mode == CaptionMode::Broadcast, "Broadcast")
                        .clicked()
                {
                    action.new_caption_mode = Some(CaptionMode::Broadcast);
                }
                if has_py
                    && ui
                        .selectable_label(
                            view.caption_mode == CaptionMode::PyCaptions,
                            "Py-Captions",
                        )
                        .clicked()
                {
                    action.new_caption_mode = Some(CaptionMode::PyCaptions);
                }
            }),
            RightItem::Speed => hud_menu(ui, menu_id, &resp, |ui| {
                for s in SPEEDS {
                    if ui
                        .selectable_label(view.speed == s, speed_label(s))
                        .clicked()
                    {
                        action.new_speed = Some(s);
                    }
                }
            }),
            RightItem::SkipAds => {
                if resp.clicked() {
                    action.new_skip_ads = Some(!view.skip_ads);
                }
            }
            RightItem::More => hud_menu(ui, menu_id, &resp, |ui| {
                let stats = if view.show_stats {
                    "Hide stats"
                } else {
                    "Show stats"
                };
                if ui.selectable_label(view.show_stats, stats).clicked() {
                    action.new_show_stats = Some(!view.show_stats);
                }
                if ui.selectable_label(false, "Copy report").clicked() {
                    ctx.copy_text(build_report(view.player, view.now_playing));
                }
                if ui.selectable_label(false, "Save frame").clicked() {
                    action.save_frame = true;
                }
            }),
            RightItem::Pip => {
                if resp.clicked() {
                    action.new_pip = Some(!view.pip);
                }
            }
            RightItem::Pin => {
                if resp.clicked() {
                    action.new_keep_controls_visible = Some(!view.keep_controls_visible);
                }
            }
            RightItem::Fullscreen => {
                if resp.clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!is_fullscreen));
                }
            }
        }
    }
}

/// Click-or-drag seek bar in `hit`: a 4px track, accent progress, warn
/// segments for commercials and a handle while hovered or dragged.
#[allow(clippy::too_many_arguments)]
fn scrubber(
    ctx: &egui::Context,
    ui: &mut egui::Ui,
    hit: egui::Rect,
    view: &View,
    pos: f64,
    dur: f64,
    lag: Option<LiveLag>,
    ad_blocks: &[(f64, f64)],
) {
    let p = theme::palette();
    let response = ui.interact(
        hit,
        ui.id().with("hud_scrubber"),
        egui::Sense::click_and_drag(),
    );
    let active = response.hovered() || response.dragged();
    let track = egui::Rect::from_center_size(hit.center(), egui::vec2(hit.width(), 4.0));
    let x_at = |secs: f64| track.left() + (secs / dur).clamp(0.0, 1.0) as f32 * track.width();
    let radius = 2.0_f32.min(theme::small_radius().max(1.0));

    let painter = ui.painter();
    painter.rect_filled(track, radius, hud_white(64));
    let playhead_x = x_at(pos);
    let buffered = view.player.cached_ranges();
    painter.rect_filled(
        egui::Rect::from_min_max(track.left_top(), egui::pos2(playhead_x, track.bottom())),
        radius,
        p.accent,
    );
    // The stretch between the playhead and the live edge: what you're
    // behind by, ending in a live-edge marker.
    if let Some(lag) = lag {
        let edge_x = x_at(lag.edge);
        if !lag.at_live() {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(playhead_x, track.top()),
                    egui::pos2(edge_x, track.bottom()),
                ),
                0.0,
                p.warn.gamma_multiply(0.45),
            );
        }
        painter.circle_filled(egui::pos2(edge_x, track.center().y), 3.5, p.danger);
    }
    // What's already downloaded ahead of the playhead: skips that land in
    // it are instant.
    for &(start, end) in &buffered {
        let (left, right) = (x_at(start.max(pos)), x_at(end));
        if right > left + 1.0 {
            painter.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(left, track.top()),
                    egui::pos2(right, track.bottom()),
                ),
                0.0,
                hud_white(110),
            );
        }
    }
    for &(start, end) in ad_blocks {
        let (left, right) = (x_at(start), x_at(end));
        let seg = egui::Rect::from_min_max(
            egui::pos2(left, track.top()),
            egui::pos2(right.max(left + 1.0), track.bottom()),
        );
        painter.rect_filled(seg, 0.0, p.warn.gamma_multiply(0.7));
    }
    if active {
        painter.circle_filled(egui::pos2(playhead_x, track.center().y), 6.0, p.accent);
    }

    if response.clicked() || response.dragged() {
        if let Some(interact_pos) = response.interact_pointer_pos() {
            let frac = ((interact_pos.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
            let target = frac * dur;
            view.player.seek(if lag.is_some() {
                clamp_to_loaded(view.player, target)
            } else {
                target
            });
        }
    }
    if let Some(hover) = response.hover_pos() {
        let frac = ((hover.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64;
        let t = frac * dur;
        // Skipped for live: there's nothing behind the playhead to show.
        // And for a recording still in progress, whose raw file the
        // thumbnailer could only read from the start.
        let tex = if view.now_playing.live || view.now_playing.in_progress.is_some() {
            None
        } else {
            view.player
                .path()
                .and_then(|url| view.thumbs.get(ctx, &url, t))
        };
        scrub_preview(ui, track, hover.x, t, tex.as_ref());
    }
}

/// Stats for nerds, a card below the top band.
fn stats_overlay(ctx: &egui::Context, view: &View, p: &theme::Palette, layout: HudLayout) {
    egui::Area::new(egui::Id::new("player_stats_overlay"))
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(egui::pos2(
            layout.video.right() - 16.0,
            layout.top.bottom() + 8.0,
        ))
        .order(egui::Order::Tooltip)
        .show(ctx, |ui| {
            egui::Frame::default()
                .fill(p.raised.gamma_multiply(0.92))
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(p.radius)
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.label(
                        egui::RichText::new("Stats for nerds")
                            .font(theme::bold(14.0))
                            .color(p.fg),
                    );
                    let na = || "n/a".to_string();
                    stat_row(
                        ui,
                        "State",
                        if view.player.paused() {
                            "paused"
                        } else {
                            "playing"
                        },
                    );
                    stat_row(
                        ui,
                        "Dropped frames",
                        &view
                            .player
                            .dropped_frames()
                            .map(|v| v.to_string())
                            .unwrap_or_else(na),
                    );
                    stat_row(
                        ui,
                        "Decoder drops",
                        &view
                            .player
                            .decoder_dropped_frames()
                            .map(|v| v.to_string())
                            .unwrap_or_else(na),
                    );
                    stat_row(
                        ui,
                        "HW decoder",
                        &view.player.hwdec_current().unwrap_or_else(na),
                    );
                    stat_row(
                        ui,
                        "A/V sync",
                        &view
                            .player
                            .avsync_secs()
                            .map(|v| format!("{v:.3}s"))
                            .unwrap_or_else(na),
                    );
                    stat_row(
                        ui,
                        "Buffer ahead",
                        &view
                            .player
                            .buffer_ahead_secs()
                            .map(|v| format!("{v:.2}s"))
                            .unwrap_or_else(na),
                    );
                    stat_row(
                        ui,
                        "Bitrate (v/a)",
                        &format!(
                            "{} / {}",
                            fmt_bitrate(view.player.video_bitrate_bps()),
                            fmt_bitrate(view.player.audio_bitrate_bps())
                        ),
                    );
                    stat_row(
                        ui,
                        "Caption tracks",
                        &if view.caption_tracks.is_empty() {
                            "none detected".to_string()
                        } else {
                            view.caption_tracks
                                .iter()
                                .map(|t| format!("sid={} {:?}", t.sid, t.kind))
                                .collect::<Vec<_>>()
                                .join(", ")
                        },
                    );
                    ui.label(
                        egui::RichText::new(format!(
                            "Manifest: {}",
                            view.now_playing.manifest_url.as_deref().unwrap_or("n/a")
                        ))
                        .small()
                        .color(p.fg_muted),
                    );
                });
        });
}

fn fmt_secs(total: f64) -> String {
    let total = total.max(0.0) as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn fmt_bitrate(bps: Option<f64>) -> String {
    match bps {
        Some(b) if b > 0.0 => format!("{:.2} Mbps", b / 1_000_000.0),
        _ => "n/a".to_string(),
    }
}

fn stat_row(ui: &mut egui::Ui, label: &str, value: &str) {
    let p = theme::palette();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(format!("{label}:")).color(p.fg_dim));
        ui.label(egui::RichText::new(value).color(p.fg));
    });
}

/// Plain-text diagnostic report, copied to the clipboard — the mpv-native
/// equivalent of the old app's "Copy Report" button. Field set differs from
/// the old app's (no hls.js ABR "level"/bandwidth-estimate concept applies
/// to mpv) rather than being a literal port.
fn build_report(player: &Player, now_playing: &NowPlaying) -> String {
    let pos = player.position_secs().unwrap_or(0.0);
    let dur = player.duration_secs().unwrap_or(0.0);
    format!(
        "DVRDesk (native) Playback Report\n\
         Time: {}\n\
         Title: {}\n\
         ID: {}\n\
         Manifest/stream URL: {}\n\
         Playback state: {}\n\
         Position: {:.2}s / {:.2}s\n\
         Dropped frames: {}\n\
         Decoder drops: {}\n\
         HW decoder: {}\n\
         A/V sync: {}\n\
         Buffer ahead: {}\n\
         Video bitrate: {}\n\
         Audio bitrate: {}\n",
        chrono::Local::now().to_rfc3339(),
        now_playing.title,
        now_playing.id,
        now_playing.manifest_url.as_deref().unwrap_or("n/a"),
        if player.paused() { "paused" } else { "playing" },
        pos,
        dur,
        player
            .dropped_frames()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".to_string()),
        player
            .decoder_dropped_frames()
            .map(|v| v.to_string())
            .unwrap_or_else(|| "n/a".to_string()),
        player.hwdec_current().unwrap_or_else(|| "n/a".to_string()),
        player
            .avsync_secs()
            .map(|v| format!("{v:.3}s"))
            .unwrap_or_else(|| "n/a".to_string()),
        player
            .buffer_ahead_secs()
            .map(|v| format!("{v:.2}s"))
            .unwrap_or_else(|| "n/a".to_string()),
        fmt_bitrate(player.video_bitrate_bps()),
        fmt_bitrate(player.audio_bitrate_bps()),
    )
}

/// Floating card above the scrubber: the thumbnail (when one is ready) over
/// the hovered time, clamped to stay inside the window.
fn scrub_preview(
    ui: &egui::Ui,
    bar: egui::Rect,
    x: f32,
    secs: f64,
    tex: Option<&egui::TextureHandle>,
) {
    let screen = ui.ctx().screen_rect();
    let label = fmt_secs(secs);
    let thumb = tex.map(|t| {
        let s = t.size_vec2();
        let w = 160.0_f32;
        egui::vec2(w, w * s.y / s.x.max(1.0))
    });
    let card_w = thumb.map_or(56.0, |s| s.x) + 8.0;
    let card_h = thumb.map_or(0.0, |s| s.y + 4.0) + 22.0;
    let left = (x - card_w / 2.0).clamp(
        screen.left() + 4.0,
        (screen.right() - card_w - 4.0).max(screen.left() + 4.0),
    );
    // Above the bar when there's room, otherwise below it — the PIP controls
    // float along the top edge, where an above-card would be clipped.
    let above = bar.top() - card_h - 8.0;
    let top = if above >= screen.top() + 4.0 {
        above
    } else {
        (bar.bottom() + 8.0).min((screen.bottom() - card_h - 4.0).max(screen.top() + 4.0))
    };
    let rect = egui::Rect::from_min_size(egui::pos2(left, top), egui::vec2(card_w, card_h));
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("scrub_preview"),
    ));
    let p = theme::palette();
    painter.rect_filled(rect, theme::small_radius(), p.raised);
    painter.rect_stroke(
        rect,
        theme::small_radius(),
        egui::Stroke::new(1.0_f32, p.border),
    );
    let mut y = rect.top() + 4.0;
    if let (Some(t), Some(size)) = (tex, thumb) {
        let img = egui::Rect::from_min_size(egui::pos2(rect.left() + 4.0, y), size);
        painter.image(
            t.id(),
            img,
            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
        y += size.y + 4.0;
    }
    painter.text(
        egui::pos2(rect.center().x, y),
        egui::Align2::CENTER_TOP,
        label,
        egui::FontId::proportional(13.0),
        p.fg,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn viewports() -> [egui::Rect; 4] {
        [
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1080.0)),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(640.0, 360.0)),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(240.0, 135.0)),
            egui::Rect::from_min_size(egui::pos2(37.0, 11.0), egui::vec2(800.0, 450.0)),
        ]
    }

    #[test]
    fn video_is_always_the_whole_viewport() {
        for vp in viewports() {
            assert_eq!(hud_layout(vp).video, vp);
        }
    }

    #[test]
    fn bands_lie_inside_the_viewport_on_their_edges() {
        for vp in viewports() {
            let l = hud_layout(vp);
            assert!(vp.contains_rect(l.top) && vp.contains_rect(l.bottom));
            assert_eq!(l.top.min, vp.min);
            assert_eq!(l.top.width(), vp.width());
            assert_eq!(l.bottom.right_bottom(), vp.right_bottom());
            assert_eq!(l.bottom.width(), vp.width());
            assert!(l.top.bottom() <= l.bottom.top());
        }
    }
}
