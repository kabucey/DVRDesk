use std::collections::HashSet;
use std::time::{Duration, Instant};

use crate::api;
use crate::async_bridge::{self, AsyncBridge, Msg};
use crate::player::captions::{CaptionKind, CaptionMode, CaptionTrack};
use crate::player::Player;
use crate::screen::Screen;
use crate::state::now_playing::NowPlaying;
use crate::state::AppSettings;
use crate::theme;
use crate::ui;
use std::sync::Arc;

/// How often the Recent screen re-fetches while it's open — see
/// `RecentState::last_fetched`'s doc comment for why this exists at all.
/// Short enough that a newly-finished recording shows up promptly, long
/// enough not to hammer the server every frame.
const RECENT_POLL_INTERVAL: Duration = Duration::from_secs(120);

const SIDEBAR_ROW_HEIGHT: f32 = 36.0;
const SIDEBAR_ROW_PAD: f32 = 10.0;
const SIDEBAR_GLYPH_SIZE: f32 = 18.0;
const SIDEBAR_GLYPH_GAP: f32 = 10.0;
const SIDEBAR_COLLAPSED_WIDTH: f32 = 52.0;
/// Display labels, for sizing the expanded sidebar.
const NAV_LABELS: [&str; 9] = [
    "Recent",
    "Live",
    "TV shows",
    "Movies",
    "Videos",
    "Collections",
    "Downloads",
    "Search",
    "Settings",
];

pub struct App {
    settings: AppSettings,
    settings_ui: ui::settings::SettingsState,
    screen: Screen,
    bridge: AsyncBridge,
    player: Result<Arc<Player>, String>,

    // --- Phase 2 spike carryover: manual manifest-URL playback test panel.
    // Superseded by real playback wiring (double-click a recording) in
    // Phase 5 — kept for now so player-level testing doesn't regress while
    // the shell is being built out.
    test_manifest_url: String,
    test_loaded_url: Option<String>,
    test_sid: u32,

    recent: ui::recent::RecentState,
    tv_shows: ui::tv_shows::TvShowsState,
    movies: ui::movies::MoviesState,
    library: ui::library::LibraryState,
    collections: ui::collections::CollectionsState,
    search: ui::search::SearchState,
    live: ui::live::LiveState,

    now_playing: Option<NowPlaying>,
    /// Held while a video is playing (not paused), so the OS doesn't blank
    /// the screen or suspend mid-show.
    sleep_inhibit: crate::sleep_inhibit::SleepInhibitor,
    // Playback-persistence bookkeeping — direct port of VideoPlayer.tsx's
    // hasAppliedResumeRef/hasMarkedWatchedRef/saveInFlightRef/
    // lastSavedPlaybackRef guards. save_in_flight prevents overlapping PUT
    // requests the same way the old code's ref did.
    has_applied_resume: bool,
    has_marked_watched: bool,
    save_in_flight: bool,
    last_saved_position: f64,

    // Caption state for the current playback session — mirrors
    // VideoPlayer.tsx's local hasSrt/hasBroadcast/captionMode useState, not
    // part of NowPlaying since the old store never tracked this either.
    caption_tracks: Vec<CaptionTrack>,
    caption_mode: CaptionMode,
    applied_caption_sid: Option<u32>,

    // Commercial auto-skip — port of VideoPlayer.tsx's skipAds toggle and
    // adBlocks logic. disabled_ad_blocks is reserved for the manual-seek
    // override tracking the old app has; not populated yet since there's no
    // seek/scrub UI in the overlay for a user to trigger it with.
    skip_ads: bool,
    disabled_ad_blocks: HashSet<usize>,
    skip_toast_until: Option<Instant>,

    /// Playback speed of the current recording or video. Speed belongs to
    /// the content, so every new video starts back at 1x. Live channels
    /// always play at 1x.
    playback_speed: f64,

    /// Video popped out into its own picture-in-picture window. Survives
    /// starting another video without closing (channel-surfing from the
    /// guide keeps the video in the PIP window); closing playback resets it.
    player_pip: bool,

    /// The URL or local path last handed to mpv. Until mpv reports it as
    /// its current `path`, position/duration/tracks still describe the
    /// previous file — see `player_on_current_file`.
    playing_url: String,

    /// Last time the player overlay saw pointer activity (movement, click,
    /// or press) — reset whenever a new playback session starts. Drives
    /// auto-hiding the live-channel control chrome after a few seconds of
    /// inactivity so the video can fill the frame; recordings keep their
    /// controls up regardless (see `player_overlay::show`'s own gating).
    player_controls_active_since: Instant,
    /// Scrubber hover thumbnails (lazy headless mpv; see `player::thumbs`).
    scrub_thumbs: Arc<crate::player::thumbs::Thumbnails>,
    /// State shared with the popped-out player's own viewport (see
    /// `player_overlay::PipState`).
    pip_shared: ui::player_overlay::PipShared,
    /// Whether the PIP window is up — tells the mpv repaint thread which
    /// viewport the video frames repaint.
    pip_active: Arc<std::sync::atomic::AtomicBool>,

    // Diagnostics — gated on settings.diagnostics_enabled, matching the
    // old app's Shift+S stats overlay / Copy Report button.
    show_stats: bool,
    /// The caption style last pushed to mpv, so it's only re-sent when the
    /// user changes it in Settings.
    applied_caption_style: Option<crate::state::settings::CaptionStyle>,
    applied_on_top: Option<bool>,
    /// Servers already checked for a history service on their own host,
    /// so each is probed once per session.
    history_discovery_tried: std::collections::HashSet<String>,
    mpv_needed: ui::mpv_needed::MpvNeededState,
    /// The `?` keyboard shortcuts overlay.
    show_shortcuts: bool,
    /// The last input was the keyboard: hover effects and the mouse cursor
    /// are hidden until the mouse is used again (see `raw_input_hook`).
    keyboard_mode: bool,
    /// Last pointer position egui was told about, so a wheel scroll or
    /// click after keyboard use can put the pointer back where it is.
    last_pointer: Option<egui::Pos2>,

    /// Set when navigating to a recording from a past guide slot whose
    /// series has an active pass — shown as a small dismissible banner
    /// above the detail screen. Informational only; this app has no
    /// pass-management UI to link to.
    pending_pass_notice: Option<String>,

    /// The last thing that failed, shown as a dismissible error banner: a
    /// playback attempt (mpv can't load the file, or an in-progress
    /// recording's stream can't be resolved) or a trash / watched change.
    /// All of these used to fail silently.
    error_notice: Option<String>,

    /// The open Details / Debug Log dialog, if any.
    file_info: Option<FileInfoDialog>,

    /// `Some` once a genuinely newer `native-v*` release is found — see
    /// `api/github.rs`'s doc comment for why this is scoped to that tag
    /// prefix specifically rather than trusting GitHub's own "latest"
    /// notion. Checked once, fired from `App::new()`, not gated behind any
    /// particular screen since it's shown globally like `pending_pass_notice`.
    update_info: Option<crate::api::github::UpdateInfo>,
    update_dismissed: bool,

    downloads: crate::downloads::Downloads,
    /// Whether the DVR can serve a recording's file, checked from the
    /// detail page (see `crate::file_check`).
    file_checks: crate::file_check::FileChecks,
    deploys: crate::deploy::Deploys,
    channel_genres: crate::channel_genres::ChannelGenres,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        egui_extras::install_image_loaders(&cc.egui_ctx);

        let settings = AppSettings::load();
        // Palette, fonts and style (live Omarchy theme or built-in fallback).
        theme::install(&cc.egui_ctx, settings.theme);
        let settings_ui = ui::settings::SettingsState::new(&settings);

        let pip_active = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let player = match cc.get_proc_address {
            Some(get_proc_address) => {
                let mpv_log = settings
                    .diagnostics_enabled
                    .then(|| settings.cache_path().join("mpv.log"));
                Player::new(
                    get_proc_address,
                    mpv_log.as_deref(),
                    repaint_notifier(cc.egui_ctx.clone(), pip_active.clone()),
                )
                .map(Arc::new)
            }
            None => Err(
                "cc.get_proc_address is None — eframe is not using the Glow renderer".to_string(),
            ),
        };
        if let Err(e) = &player {
            crate::logline!("player unavailable: {e}");
        }
        let player_failed = player.is_err();

        let bridge = AsyncBridge::new();
        let downloads = crate::downloads::Downloads::new(
            bridge.runtime.handle().clone(),
            settings.download_path(),
            cc.egui_ctx.clone(),
        );
        let deploys =
            crate::deploy::Deploys::new(bridge.runtime.handle().clone(), cc.egui_ctx.clone());
        let file_checks = crate::file_check::FileChecks::new(
            bridge.runtime.handle().clone(),
            cc.egui_ctx.clone(),
        );
        let channel_genres = crate::channel_genres::ChannelGenres::load(
            crate::paths::data_dir().map(|d| d.join("channel_genres.json")),
        );

        // Fired once, unconditionally — not gated behind any screen, same
        // reasoning as the old Tauri app's own equivalent `useEffect`
        // (runs once on mount regardless of which route is active).
        {
            let tx = bridge.tx.clone();
            let ctx = cc.egui_ctx.clone();
            bridge.runtime.spawn(async move {
                let result = api::github::fetch_update_info().await;
                async_bridge::send_and_repaint(&tx, &ctx, Msg::UpdateCheckResult(result));
            });
        }

        // With no server there is nothing to browse, so start where one is added.
        let screen = if settings.servers.is_empty() {
            Screen::Settings
        } else {
            Screen::default()
        };

        Self {
            settings,
            settings_ui,
            screen,
            bridge,
            player,
            test_manifest_url: String::new(),
            test_loaded_url: None,
            test_sid: 1,

            recent: ui::recent::RecentState::default(),
            tv_shows: ui::tv_shows::TvShowsState::default(),
            movies: ui::movies::MoviesState::default(),
            library: ui::library::LibraryState::default(),
            collections: ui::collections::CollectionsState::default(),
            search: ui::search::SearchState::default(),
            live: ui::live::LiveState::default(),

            now_playing: None,
            sleep_inhibit: Default::default(),
            has_applied_resume: false,
            has_marked_watched: false,
            save_in_flight: false,
            last_saved_position: -1.0,

            caption_tracks: Vec::new(),
            caption_mode: CaptionMode::Off,
            applied_caption_sid: None,

            skip_ads: true,
            disabled_ad_blocks: HashSet::new(),
            skip_toast_until: None,

            playback_speed: 1.0,

            player_pip: false,
            playing_url: String::new(),
            player_controls_active_since: Instant::now(),
            scrub_thumbs: Default::default(),
            pip_shared: ui::player_overlay::new_pip_shared(),
            pip_active,

            show_stats: false,
            applied_caption_style: None,
            applied_on_top: None,
            history_discovery_tried: std::collections::HashSet::new(),
            show_shortcuts: false,
            keyboard_mode: false,
            last_pointer: None,
            mpv_needed: ui::mpv_needed::MpvNeededState {
                // Shown straight away when libmpv couldn't be loaded.
                open: player_failed,
                ..Default::default()
            },

            pending_pass_notice: None,
            error_notice: None,
            file_info: None,
            update_info: None,
            update_dismissed: false,

            downloads,
            file_checks,
            deploys,
            channel_genres,
        }
    }

    /// Starts playback of a recording. A *completed* one plays immediately,
    /// synchronously, via the direct `stream.mpg` endpoint (confirmed in
    /// the Phase 2 spike to start fastest and be the only path carrying
    /// caption tracks). A still-recording one needs its HLS variant URL
    /// resolved first — see `api::recordings::resolve_hls_variant_url`'s
    /// doc comment for the root cause and why that can't be a plain
    /// synchronous URL build the way the completed case is — so that
    /// branch dispatches an async fetch instead and returns immediately;
    /// playback actually starts once `Msg::HlsVariantResolved` lands.
    ///
    /// Takes the `Recording` directly rather than an id to look up in one
    /// particular screen's cache — every screen that can play something
    /// (Recent, TV Shows, Movies) has its own list already in hand and
    /// just calls this with the item from it.
    fn start_playback(&mut self, ctx: &egui::Context, rec: &api::types::Recording) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };

        if rec.completed {
            let network_url = api::recordings::direct_play_url(&server_url, &rec.id);
            // Play from the local copy if one's finished downloading —
            // no server round trip at all. `manifest_url` still carries
            // the real network URL regardless (the diagnostics/stats
            // panel only ever reads that field, not `file_path`).
            let local = self.downloads.local_path(&rec.id);
            let play_url = local
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| network_url.clone());
            self.start_now_playing(
                &play_url,
                NowPlaying {
                    id: rec.id.clone(),
                    title: rec.title.clone(),
                    file_path: local.map(|p| p.to_string_lossy().into_owned()),
                    commercials: rec.commercials.clone(),
                    manifest_url: Some(network_url),
                    resume_time: rec.playback_time,
                    recording_kind: Some(rec.recording_kind()),
                    live: false,
                    too_short: rec.too_short(),
                    in_progress: None,
                },
            );
            return;
        }

        let tx = self.bridge.tx.clone();
        let ctx2 = ctx.clone();
        let recording = Box::new(rec.clone());
        self.bridge.runtime.spawn(async move {
            let (result, ends_at) = tokio::join!(
                api::recordings::resolve_in_progress_stream(&server_url, &recording.id),
                api::recordings::fetch_scheduled_end(&server_url, &recording.id),
            );
            async_bridge::send_and_repaint(
                &tx,
                &ctx2,
                Msg::HlsVariantResolved {
                    recording,
                    result,
                    ends_at,
                },
            );
        });
    }

    /// Same as `start_playback` but for library videos — a genuinely
    /// different type (`api::types::Video`, not `Recording`; see its doc
    /// comment for why), played with `recording_kind: None` (neither an
    /// episode nor a movie). Videos are still DVR files, so their position
    /// resumes and syncs back to the server like a recording's.
    fn start_playback_video(&mut self, video: &api::types::Video) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        let url = api::recordings::direct_play_url(&server_url, &video.id);

        self.start_now_playing(
            &url,
            NowPlaying {
                id: video.id.clone(),
                title: video
                    .video_title
                    .clone()
                    .unwrap_or_else(|| video.title.clone()),
                file_path: None,
                commercials: Vec::new(),
                manifest_url: Some(url.clone()),
                resume_time: video.playback_time,
                recording_kind: None,
                live: false,
                too_short: false,
                in_progress: None,
            },
        );
    }

    /// Live channels: always HLS (no direct-file equivalent exists — see
    /// `api::live`'s doc comment), always `recording_kind: None` (no
    /// resume/watched/persistence, matching the old app exactly).
    fn start_playback_channel(&mut self, channel: &api::types::Channel) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        let url = api::live::live_manifest_url(&server_url, channel);

        self.start_now_playing(
            &url,
            NowPlaying {
                id: channel.id.clone(),
                title: format!("{}  {}", channel.number, channel.name),
                file_path: None,
                commercials: Vec::new(),
                manifest_url: Some(url.clone()),
                resume_time: 0.0,
                recording_kind: None,
                live: true,
                too_short: false,
                in_progress: None,
            },
        );
    }

    /// Shared reset of every per-session playback guard — factored out once
    /// a second caller (library videos) needed the identical bookkeeping.
    fn start_now_playing(&mut self, url: &str, now_playing: NowPlaying) {
        self.start_now_playing_from(url, None, now_playing);
    }

    /// `start_now_playing`, or with `growing`, an in-progress recording
    /// played from its raw file (`url`), opened at the resume point itself.
    fn start_now_playing_from(
        &mut self,
        url: &str,
        growing: Option<crate::player::GrowingSource>,
        now_playing: NowPlaying,
    ) {
        self.error_notice = None;
        let Ok(player) = &self.player else {
            self.mpv_needed.open = true;
            return;
        };
        let resumes_itself = growing.is_some();
        match growing {
            Some(src) => {
                let start = if now_playing.resume_time > 5.0 {
                    now_playing.resume_time
                } else {
                    0.0
                };
                player.load_growing(src, start);
            }
            None => player.load_url(url),
        }
        // mpv keeps `speed` across loads, so it's reset explicitly.
        self.playback_speed = 1.0;
        player.set_speed(1.0);
        self.playing_url = url.to_string();

        self.now_playing = Some(now_playing);
        self.has_applied_resume = resumes_itself;
        self.has_marked_watched = false;
        self.save_in_flight = false;
        self.last_saved_position = -1.0;

        self.caption_tracks = Vec::new();
        self.caption_mode = CaptionMode::Off;
        self.applied_caption_sid = None;

        self.skip_ads = true;
        self.disabled_ad_blocks = HashSet::new();
        self.skip_toast_until = None;

        // Controls start visible on every new tune/play, then auto-hide
        // (live only) after a few seconds of inactivity — not hidden
        // instantly on the very frame playback starts.
        self.player_controls_active_since = Instant::now();
        self.scrub_thumbs.reset();
    }

    /// Refreshes the known caption tracks and applies `caption_mode` if the
    /// desired track differs from what's currently selected in mpv. Cheap
    /// to call every frame — see `player::captions` for why that (rather
    /// than trying to catch one precise "file loaded" event) is what
    /// actually fixes the sid-timing race found during manual testing.
    /// Whether mpv has actually switched to the file last loaded. Every
    /// per-frame tick below checks this first: on the frame Play is
    /// pressed, mpv still reports the previous file's position, duration
    /// and tracks, which was applying the new recording's resume seek
    /// against the old file (and losing it), and could save the old file's
    /// position — or mark the new recording watched — on the new one.
    fn player_on_current_file(&self) -> bool {
        match &self.player {
            Ok(player) => player.path().as_deref() == Some(self.playing_url.as_str()),
            Err(_) => false,
        }
    }

    fn tick_captions(&mut self) {
        let Ok(player) = &self.player else {
            return;
        };
        self.caption_tracks = player.caption_tracks();

        let desired_sid = match self.caption_mode {
            CaptionMode::Off => Some(0),
            CaptionMode::PyCaptions => {
                crate::player::captions::find_by_kind(&self.caption_tracks, CaptionKind::PyCaptions)
            }
            CaptionMode::Broadcast => {
                crate::player::captions::find_by_kind(&self.caption_tracks, CaptionKind::Broadcast)
            }
        };

        if let Some(sid) = desired_sid {
            if self.applied_caption_sid != Some(sid) {
                player.set_sid(sid);
                self.applied_caption_sid = Some(sid);
            }
        }
    }

    /// Auto-skips past commercial blocks — port of VideoPlayer.tsx's
    /// onTimeUpdate ad-skip check. Manual-override tracking (re-enabling
    /// auto-skip after seeking well before a block, disabling it after
    /// seeking back into one) isn't ported yet — no seek/scrub UI exists
    /// for a user to trigger that distinction with.
    fn tick_commercial_skip(&mut self) {
        if !self.skip_ads {
            return;
        }
        let Some(now_playing) = &self.now_playing else {
            return;
        };
        let Ok(player) = &self.player else {
            return;
        };

        let pos = player.position_secs().unwrap_or(0.0);
        let blocks = crate::player::commercial_skip::ad_blocks(&now_playing.commercials);
        if let Some((_, seek_to)) =
            crate::player::commercial_skip::block_to_skip(&blocks, &self.disabled_ad_blocks, pos)
        {
            player.seek(seek_to);
            self.skip_toast_until = Some(Instant::now() + Duration::from_millis(1500));
        }
    }

    /// Resume-on-open, mark-watched-at-90%, and debounced/coalesced
    /// position persistence — ported from VideoPlayer.tsx's onTimeUpdate
    /// handler and persistPlaybackUpdate/queuePlaybackUpdate. Called every
    /// frame while a recording is playing; the guards above (not raw
    /// per-frame firing) are what keep this cheap and non-overlapping.
    fn tick_playback_persistence(&mut self, ctx: &egui::Context) {
        let Some(now_playing) = &self.now_playing else {
            return;
        };
        // Live TV has no position to keep. Recordings and library videos
        // are both DVR files (`/dvr/files/{id}`), so both resume and sync
        // their position and watched state the same way.
        if now_playing.live {
            return;
        }
        let Ok(player) = &self.player else {
            return;
        };

        let pos = player.position_secs().unwrap_or(0.0);
        let dur = player.duration_secs().unwrap_or(0.0);

        if !self.has_applied_resume
            && now_playing.resume_time > 5.0
            && dur.is_finite()
            && dur > 0.0
            && now_playing.resume_time < (dur - 10.0).max(10.0)
        {
            player.seek(now_playing.resume_time);
            self.has_applied_resume = true;
        }

        let mut mark_watched_now = false;
        let mut force_save = false;
        if !self.has_marked_watched && dur > 0.0 && pos / dur >= 0.9 {
            self.has_marked_watched = true;
            mark_watched_now = true;
            force_save = true;
        }

        let delta = (pos - self.last_saved_position).abs();
        if !self.save_in_flight && (force_save || delta >= 20.0) {
            let Some(server_url) = self.active_server_url() else {
                return;
            };
            self.save_in_flight = true;
            let id = now_playing.id.clone();
            let id_for_msg = id.clone();
            let tx = self.bridge.tx.clone();
            let ctx = ctx.clone();
            self.bridge.runtime.spawn(async move {
                let result = api::recordings::persist_playback_update(
                    &server_url,
                    &id,
                    pos,
                    mark_watched_now,
                )
                .await;
                async_bridge::send_and_repaint(
                    &tx,
                    &ctx,
                    Msg::PlaybackPersisted {
                        id: id_for_msg,
                        position: pos,
                        watched: mark_watched_now,
                        result,
                    },
                );
            });
        }
    }

    /// Fires a final best-effort save on close, matching the old cleanup
    /// effect's `queuePlaybackUpdate(video.currentTime, true)`. Routed
    /// through the same Msg path as the periodic saves (not just fired and
    /// forgotten) so the local recordings cache gets patched with this
    /// final position too — otherwise the last few seconds between the last
    /// periodic save and clicking Close wouldn't be reflected if the same
    /// recording is reopened later in this session.
    /// Diagnostics: saves mpv's decoded frame to `{cache}/frames/`. Taken
    /// alongside an OS screenshot of the same moment, a clean frame here
    /// with artifacts on screen means the corruption is in our GL rendering,
    /// not in the stream or the decoder.
    fn save_player_frame(&self) {
        let (Some(now_playing), Ok(player)) = (&self.now_playing, &self.player) else {
            return;
        };
        let dir = self.settings.cache_path().join("frames");
        if let Err(e) = std::fs::create_dir_all(&dir) {
            crate::logline!("save frame: couldn't create {}: {e}", dir.display());
            return;
        }
        let path = dir.join(format!(
            "frame-{}.png",
            chrono::Local::now().format("%Y%m%d-%H%M%S%.3f")
        ));
        let ok = player.save_video_frame(&path);
        crate::logline!(
            "save frame: {} ({}) at {:.2}s, hwdec={} -> {} [{}]",
            now_playing.title,
            now_playing.manifest_url.as_deref().unwrap_or("n/a"),
            player.position_secs().unwrap_or(0.0),
            player.hwdec_current().unwrap_or_else(|| "n/a".to_string()),
            path.display(),
            if ok { "ok" } else { "failed" }
        );
    }

    /// Opens the Details / Debug Log dialog for a recording and fetches its
    /// text from the DVR.
    fn open_file_info(
        &mut self,
        ctx: &egui::Context,
        kind: ui::recording_detail::FileInfo,
        rec: &api::types::Recording,
    ) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        let subtitle = match (&rec.episode_title, rec.season_number, rec.episode_number) {
            (Some(ep), Some(s), Some(e)) => format!(" S{s}E{e} {ep}"),
            (Some(ep), _, _) => format!(" {ep}"),
            _ => String::new(),
        };
        self.file_info = Some(FileInfoDialog {
            id: rec.id.clone(),
            kind,
            title: format!("{}: {}{subtitle}", kind.label(), rec.title),
            body: None,
        });
        let id = rec.id.clone();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            use ui::file_details::FileInfoBody;
            let result = match kind {
                ui::recording_detail::FileInfo::Details => {
                    api::recordings::fetch_file_details(&server_url, &id)
                        .await
                        .map(|record| FileInfoBody::Details {
                            raw: serde_json::to_string_pretty(&record).unwrap_or_default(),
                            record,
                        })
                }
                ui::recording_detail::FileInfo::DebugLog => {
                    api::recordings::fetch_file_log(&server_url, &id)
                        .await
                        .map(FileInfoBody::Log)
                }
            };
            async_bridge::send_and_repaint(&tx, &ctx, Msg::FileInfoLoaded { id, kind, result });
        });
    }

    /// The Details / Debug Log dialog: a resizable window with the record
    /// rendered as sections (`ui::file_details`), or the log as scrollable,
    /// selectable monospace text.
    fn show_file_info(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.file_info else {
            return;
        };
        let mut open = true;
        // A modal for the keyboard: list keys underneath stay put while it's
        // open, and Esc closes it. Sized to fit tiled windows down to ~400pt.
        ui::nav::set_modal_open(ctx, true);
        if !ctx.wants_keyboard_input()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            open = false;
        }
        let screen = ctx.screen_rect().size();
        let max = egui::vec2((screen.x - 32.0).max(200.0), (screen.y - 32.0).max(160.0));
        egui::Window::new(&dialog.title)
            .id(egui::Id::new("file_info_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_size([720.0_f32.min(max.x), 520.0_f32.min(max.y)])
            .max_size(max)
            .show(ctx, |ui| match &dialog.body {
                None => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Loading…");
                    });
                }
                Some(Err(e)) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                }
                Some(Ok(ui::file_details::FileInfoBody::Details { record, raw })) => {
                    if ui.button("Copy JSON").clicked() {
                        ctx.copy_text(raw.clone());
                    }
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| ui::file_details::show(ui, record, raw));
                }
                Some(Ok(ui::file_details::FileInfoBody::Log(text))) if text.trim().is_empty() => {
                    ui.weak("The DVR returned an empty log for this recording.");
                }
                Some(Ok(ui::file_details::FileInfoBody::Log(text))) => {
                    if ui.button("Copy").clicked() {
                        ctx.copy_text(text.clone());
                    }
                    egui::ScrollArea::both()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            // Read-only (`&str`) but still selectable, so
                            // part of it can be copied too.
                            ui.add(
                                egui::TextEdit::multiline(&mut text.as_str())
                                    .font(egui::TextStyle::Monospace)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                }
            });
        if !open {
            self.file_info = None;
        }
    }

    fn stop_playback(&mut self, ctx: &egui::Context) {
        // Only save a position mpv actually reports for this recording —
        // not the previous file's (closed before mpv switched over), or 0
        // for one that failed to load.
        let on_current_file = self.player_on_current_file();
        if let (Some(now_playing), Ok(player)) = (&self.now_playing, &self.player) {
            if !now_playing.live && on_current_file {
                if let Some(server_url) = self.active_server_url() {
                    let pos = player.position_secs().unwrap_or(0.0);
                    let id = now_playing.id.clone();
                    let tx = self.bridge.tx.clone();
                    let ctx = ctx.clone();
                    self.bridge.runtime.spawn(async move {
                        let result =
                            api::recordings::persist_playback_update(&server_url, &id, pos, false)
                                .await;
                        async_bridge::send_and_repaint(
                            &tx,
                            &ctx,
                            Msg::PlaybackPersisted {
                                id,
                                position: pos,
                                watched: false,
                                result,
                            },
                        );
                    });
                }
            }
            player.stop();
        }
        self.scrub_thumbs.reset();
        self.now_playing = None;
        // Closing ends a pop-out, so the next video starts docked. Tuning
        // another channel while popped out doesn't come through here and
        // stays in the PIP window.
        self.player_pip = false;
        // The only Fullscreen/Exit Fullscreen control lives in the player
        // overlay — closing playback while fullscreen used to strand the
        // whole app fullscreen with no way back out.
        if ctx.input(|i| i.viewport().fullscreen).unwrap_or(false) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
    }

    fn drain_messages(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.bridge.rx.try_recv() {
            match msg {
                Msg::UpdateCheckResult(result) => {
                    if let Ok(Some(info)) = result {
                        self.update_info = Some(info);
                    }
                    // A failed/empty check is silently ignored, same as
                    // the old app's own update-checker — nothing useful to
                    // show the user either way, and this isn't worth an
                    // error banner of its own.
                }
                Msg::ProbeResult {
                    server_id,
                    reachable,
                } => {
                    self.settings_ui.probe_completed(&server_id, reachable);
                }
                Msg::RecordingsLoaded(result) => {
                    self.recent.items = match result {
                        Ok(recordings) => ui::Loaded::Ready(recordings),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::RecentChannelsLoaded(result) => {
                    // Non-fatal either way — the row-rendering code just
                    // treats anything but `Loaded::Ready` as "no logos
                    // available yet," same as a channel simply not being
                    // in the map. `Err` (not retried, unlike `Idle`) so a
                    // failed fetch doesn't loop forever re-requesting it.
                    self.recent.channels = match result {
                        Ok(channels) => ui::Loaded::Ready(channels),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::PlaybackPersisted {
                    id,
                    position,
                    watched,
                    result,
                } => {
                    self.save_in_flight = false;
                    match result {
                        Ok(()) => {
                            self.last_saved_position = position;
                            // Patch every in-memory cache that might hold
                            // this recording — the server has the new
                            // position now, but without this, reopening the
                            // same recording later in this session (from
                            // any screen, not just the one played from)
                            // would still read the stale playback_time from
                            // its initial fetch and resume from 0 instead of
                            // where the save left off (confirmed as an
                            // actual bug, not just theoretical).
                            patch_playback(&mut self.recent.items, &id, position, watched);
                            patch_playback(&mut self.tv_shows.episodes, &id, position, watched);
                            patch_playback(&mut self.movies.items, &id, position, watched);
                            patch_video_playback(&mut self.library.videos, &id, position, watched);
                        }
                        Err(e) => eprintln!("playback persistence: {e}"),
                    }
                }
                Msg::MoviesLoaded(result) => {
                    self.movies.items = match result {
                        Ok(movies) => ui::Loaded::Ready(movies),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::VideoGroupsLoaded(result) => {
                    self.library.groups = match result {
                        Ok(groups) => ui::Loaded::Ready(groups),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::VideosLoaded { group_id, result } => {
                    if self.library.videos_group_id.as_deref() == Some(group_id.as_str()) {
                        self.library.videos = match result {
                            Ok(videos) => ui::Loaded::Ready(videos),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::SearchShowsLoaded(result) => {
                    self.search.shows = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::SearchEpisodesLoaded(result) => {
                    self.search.episodes = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::SearchMoviesLoaded(result) => {
                    self.search.movies = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::SearchVideosLoaded(result) => {
                    self.search.videos = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::ChannelsLoaded { server_id, result } => {
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str()) {
                        self.live.channels = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                        self.seed_channel_genres_if_ready();
                    }
                }
                Msg::ShowsLoaded(result) => {
                    self.tv_shows.shows = match result {
                        Ok(shows) => ui::Loaded::Ready(shows),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::EpisodesLoaded { show_id, result } => {
                    // Only apply if this is still the show the user has
                    // selected — a stale in-flight fetch from a show they've
                    // since navigated away from shouldn't clobber newer data.
                    if self.tv_shows.episodes_show_id.as_deref() == Some(show_id.as_str()) {
                        self.tv_shows.episodes = match result {
                            Ok(episodes) => ui::Loaded::Ready(episodes),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::WatchedToggled {
                    id,
                    watched,
                    result,
                } => {
                    if let Err(e) = result {
                        crate::logline!(
                            "watched-toggle {id}: {e} — rolling back optimistic update"
                        );
                        self.error_notice = Some(format!(
                            "Couldn't mark {} {}: {e}",
                            recording_title(&self.tv_shows.episodes, &id),
                            if watched { "watched" } else { "unwatched" }
                        ));
                        // Roll back the optimistic flip applied at click time.
                        patch_watched(&mut self.tv_shows.episodes, &id, !watched);
                        patch_watched(&mut self.recent.items, &id, !watched);
                        patch_watched(&mut self.movies.items, &id, !watched);
                    }
                }
                Msg::Trashed { id, result } => {
                    if let Err(e) = result {
                        crate::logline!("trash {id}: {e}");
                        let what = match &self.library.videos {
                            ui::Loaded::Ready(videos) => {
                                videos.iter().find(|v| v.id == id).map(|v| {
                                    format!("\"{}\"", v.video_title.as_deref().unwrap_or(&v.title))
                                })
                            }
                            _ => None,
                        }
                        .unwrap_or_else(|| recording_title(&self.tv_shows.episodes, &id));
                        self.error_notice = Some(format!("Couldn't delete {what}: {e}"));
                    } else {
                        // Grab the trashed episode's show/watched status
                        // before removing it — needed to patch the TV Shows
                        // left-panel show list (episode-count badge, and
                        // removing the show entirely once its last episode
                        // is gone), which otherwise stays stale forever
                        // since `tv_shows.shows` is fetched once and cached.
                        let trashed_show = find_recording(&self.tv_shows.episodes, &id)
                            .map(|r| (r.show_id.clone(), r.watched));

                        remove_recording(&mut self.tv_shows.episodes, &id);
                        remove_recording(&mut self.recent.items, &id);
                        remove_recording(&mut self.movies.items, &id);
                        self.remove_library_video(&id);

                        if let Some((Some(show_id), was_watched)) = trashed_show {
                            let show_removed = patch_show_episode_removed(
                                &mut self.tv_shows.shows,
                                &show_id,
                                was_watched,
                            );
                            if let Screen::TvShows {
                                show_id: sel_show,
                                episode_id: sel_ep,
                                ..
                            } = &mut self.screen
                            {
                                if sel_ep.as_deref() == Some(id.as_str()) {
                                    *sel_ep = None;
                                }
                                if show_removed && sel_show.as_deref() == Some(show_id.as_str()) {
                                    *sel_show = None;
                                    *sel_ep = None;
                                }
                            }
                        }
                    }
                }
                Msg::GuideLoaded {
                    server_id,
                    day,
                    result,
                } => {
                    // Dropped when the user has since picked another day, as
                    // well as for a server that's no longer active.
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str())
                        && day == self.live.day
                    {
                        self.live.guide = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                        self.seed_channel_genres_if_ready();
                    }
                }
                Msg::GuideJobsLoaded { server_id, result } => {
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str()) {
                        self.live.jobs = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::GuideRulesLoaded { server_id, result } => {
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str()) {
                        self.live.rules = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::CollectionsLoaded(result) => {
                    self.collections.collections = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::CollectionShowsLoaded {
                    collection_id,
                    result,
                } => {
                    if self.collections.shows_collection_id.as_deref()
                        == Some(collection_id.as_str())
                    {
                        self.collections.shows = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::GuideRecordedLoaded { server_id, result } => {
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str()) {
                        self.live.recorded = match result {
                            Ok(v) => ui::Loaded::Ready(v),
                            Err(e) => ui::Loaded::Err(e),
                        };
                    }
                }
                Msg::GuideDefaultPaddingLoaded { server_id, result } => {
                    // Best-effort — a failure here just means the dialog
                    // falls back to its own hardcoded (0, 60) default
                    // rather than the server's configured one.
                    if self.settings.active_server_id.as_deref() == Some(server_id.as_str()) {
                        if let Ok(padding) = result {
                            self.live.default_padding = Some(padding);
                        }
                    }
                }
                Msg::GuideSeriesAiringLoaded {
                    channel,
                    time,
                    result,
                } => {
                    // Ignore a stale response for a dialog the user has
                    // since closed or replaced with a different program's.
                    let matches_open_dialog = self
                        .live
                        .dialog
                        .as_ref()
                        .map(|d| d.program.channel == channel && d.program.start == time)
                        .unwrap_or(false);
                    if !matches_open_dialog {
                        continue;
                    }
                    let Some(dialog) = self.live.dialog.as_mut() else {
                        continue;
                    };
                    match result {
                        Ok((airings, has_rule)) => {
                            dialog.existing_pass = has_rule;
                            match api::guide::find_matching_airing(&airings, &channel, time) {
                                Some(airing) => dialog.airing = ui::Loaded::Ready(airing),
                                None => {
                                    dialog.airing = ui::Loaded::Ready(
                                        api::guide::build_fallback_airing(&dialog.program),
                                    );
                                }
                            }
                        }
                        Err(e) => dialog.airing = ui::Loaded::Err(e),
                    }
                }
                Msg::GuideJobCreated(result) => {
                    if let Some(dialog) = self.live.dialog.as_mut() {
                        dialog.busy = false;
                        dialog.message = Some(match &result {
                            Ok(()) => Ok("Recording scheduled.".to_string()),
                            Err(e) => Err(e.clone()),
                        });
                    }
                    if result.is_ok() {
                        self.live.jobs = ui::Loaded::Idle;
                        self.live.recorded = ui::Loaded::Idle;
                    }
                }
                Msg::GuidePassCreated(result) => {
                    if let Some(dialog) = self.live.dialog.as_mut() {
                        dialog.busy = false;
                        dialog.message = Some(match &result {
                            Ok(()) => Ok("Pass created.".to_string()),
                            Err(e) => Err(e.clone()),
                        });
                        if result.is_ok() {
                            dialog.existing_pass = true;
                        }
                    }
                    if result.is_ok() {
                        self.live.rules = ui::Loaded::Idle;
                    }
                }
                Msg::GuideHistoryLoaded(result) => {
                    self.live.history = match result {
                        Ok(v) => ui::Loaded::Ready(v),
                        Err(e) => ui::Loaded::Err(e),
                    };
                }
                Msg::HistoryServiceProbeResult(result) => {
                    self.settings_ui.history_probe_completed(result);
                }
                Msg::HistoryServiceDiscovered { server_id, url } => {
                    if self.settings.history_service_url.is_none()
                        && self.settings.active_server_id.as_deref() == Some(server_id.as_str())
                    {
                        crate::logline!("guide history: found a service at {url}, using it");
                        self.settings.history_service_url = Some(url.clone());
                        if let Err(e) = self.settings.save() {
                            crate::logline!("settings: failed to save: {e}");
                        }
                        self.settings_ui.history_url_changed(&url);
                        self.live.history = ui::Loaded::Idle;
                    }
                }
                Msg::PastRecordingLoaded { result, has_pass } => match result {
                    Ok(rec) => {
                        use crate::state::now_playing::RecordingKind;
                        match rec.recording_kind() {
                            RecordingKind::Episode => {
                                self.screen = Screen::TvShows {
                                    show_id: rec.show_id.clone(),
                                    episode_id: Some(rec.id.clone()),
                                    filter: None,
                                };
                            }
                            RecordingKind::Movie => {
                                self.screen = Screen::Movies {
                                    movie_id: Some(rec.id.clone()),
                                };
                            }
                        }
                        self.pending_pass_notice = if has_pass {
                            Some("This series has an active pass.".to_string())
                        } else {
                            None
                        };
                    }
                    Err(e) => eprintln!("past recording lookup: {e}"),
                },
                Msg::PlayFetchedRecording(result) => match result {
                    Ok(rec) => self.start_playback(ctx, &rec),
                    Err(e) => eprintln!("in-progress recording lookup: {e}"),
                },
                Msg::FileInfoLoaded { id, kind, result } => {
                    // Dropped if the dialog was closed or switched to
                    // another recording/view while this was in flight.
                    if let Some(dialog) = &mut self.file_info {
                        if dialog.id == id && dialog.kind == kind {
                            dialog.body = Some(result);
                        }
                    }
                }
                Msg::HlsVariantResolved {
                    recording,
                    result,
                    ends_at,
                } => match result {
                    Ok(stream) => {
                        let (url, growing) = match stream {
                            api::recordings::InProgressStream::Raw {
                                url,
                                first_pts,
                                size,
                                duration,
                            } => (
                                url.clone(),
                                Some(crate::player::GrowingSource {
                                    url,
                                    first_pts,
                                    started_at: recording.created_at as f64 / 1000.0,
                                    size,
                                    duration,
                                }),
                            ),
                            api::recordings::InProgressStream::Hls(url) => (url, None),
                        };
                        self.start_now_playing_from(
                            &url,
                            growing,
                            NowPlaying {
                                id: recording.id.clone(),
                                title: recording.title.clone(),
                                file_path: None,
                                commercials: recording.commercials.clone(),
                                manifest_url: Some(url.clone()),
                                resume_time: recording.playback_time,
                                recording_kind: Some(recording.recording_kind()),
                                live: false,
                                too_short: recording.too_short(),
                                in_progress: Some(crate::state::now_playing::InProgress {
                                    started_at: recording.created_at as f64 / 1000.0,
                                    ends_at: ends_at.map(|t| t as f64),
                                }),
                            },
                        );
                    }
                    Err(e) => {
                        crate::logline!(
                            "HLS variant resolution for in-progress recording {}: {e}",
                            recording.id
                        );
                        self.error_notice =
                            Some(format!("Couldn't play \"{}\": {e}", recording.title));
                    }
                },
            }
        }
    }

    /// With no guide history URL set, checks once whether a history
    /// service is answering on the active Channels DVR server's own host at
    /// the default port — the recommended setup (installed from Settings on
    /// the DVR's PC), which then needs no setup on any other client.
    fn discover_history_service(&mut self, ctx: &egui::Context) {
        if self.settings.history_service_url.is_some() {
            return;
        }
        let (Some(server_id), Some(server_url)) = (
            self.settings.active_server_id.clone(),
            self.active_server_url(),
        ) else {
            return;
        };
        if !self.history_discovery_tried.insert(server_id.clone()) {
            return;
        }
        let Some(host) = reqwest::Url::parse(&server_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
        else {
            return;
        };
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        };
        let url = format!("http://{host}:8790");
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            if api::guide_history::is_history_service(&url).await {
                async_bridge::send_and_repaint(
                    &tx,
                    &ctx,
                    Msg::HistoryServiceDiscovered { server_id, url },
                );
            }
        });
    }

    fn active_server_url(&self) -> Option<String> {
        let active_id = self.settings.active_server_id.as_deref()?;
        self.settings
            .servers
            .iter()
            .find(|s| s.id == active_id)
            .map(|s| s.url.clone())
    }

    /// Switching servers from the sidebar dropdown needs to actually
    /// switch — every screen's cached data belongs to whichever server was
    /// active when it was fetched, and each screen's `ensure_*_loaded`
    /// only fetches once (`Loaded::Idle` is its trigger), so without this
    /// picking a different server would silently keep showing the
    /// previous one's data until the app restarted. Resets every screen's
    /// fetch state back to `Idle` so the currently-visible one refetches
    /// immediately and the rest pick up the new server next time they're
    /// visited — and stops any active playback first, since it would
    /// otherwise keep streaming from a server that's no longer selected.
    ///
    /// Resetting to `Idle` alone isn't quite enough with more than one
    /// server configured, though: switching to server B re-fetches Live's
    /// channels/guide, but if the user switches back to server A *before*
    /// B's fetch lands, B's response arrives after A is active again — and
    /// with nothing tying that response to the server it was requested
    /// for, it would silently overwrite A's live grid with B's channels
    /// (confirmed as the cause of a real report: adding a second server
    /// and clicking around it made the *first* server's live grid look
    /// wrong). `Msg::ChannelsLoaded`/`GuideLoaded`/etc. carry the
    /// `server_id` they were fetched for and their handlers drop the
    /// result if it no longer matches `active_server_id`, the same guard
    /// `EpisodesLoaded` already used for the equivalent per-show race.
    fn switch_active_server(&mut self, ctx: &egui::Context, new_id: String) {
        if self.settings.active_server_id.as_deref() == Some(new_id.as_str()) {
            return;
        }
        self.stop_playback(ctx);
        self.settings.active_server_id = Some(new_id);
        if let Err(e) = self.settings.save() {
            eprintln!("settings: failed to save: {e}");
        }

        self.recent.items = ui::Loaded::Idle;
        self.recent.channels = ui::Loaded::Idle;
        self.tv_shows.shows = ui::Loaded::Idle;
        self.tv_shows.episodes = ui::Loaded::Idle;
        self.tv_shows.episodes_show_id = None;
        self.movies.items = ui::Loaded::Idle;
        self.library.groups = ui::Loaded::Idle;
        self.library.videos = ui::Loaded::Idle;
        self.library.videos_group_id = None;
        self.search.shows = ui::Loaded::Idle;
        self.search.episodes = ui::Loaded::Idle;
        self.search.movies = ui::Loaded::Idle;
        self.search.videos = ui::Loaded::Idle;
        self.live.channels = ui::Loaded::Idle;
        self.live.guide = ui::Loaded::Idle;
        self.live.jobs = ui::Loaded::Idle;
        self.live.rules = ui::Loaded::Idle;
        self.live.recorded = ui::Loaded::Idle;
        self.live.history = ui::Loaded::Idle;
        self.live.default_padding = None;
        self.live.dialog = None;
        self.live.play_choice = None;
        self.live.scrolled_to_now = false;
    }

    /// Lazily kicks off the recordings fetch the first time the Recent
    /// screen actually needs data — the Rust analogue of the old page's
    /// `useEffect`-on-mount fetch, since there's no mount lifecycle here.
    fn ensure_recent_loaded(&mut self, ctx: &egui::Context) {
        // Refetches every `RECENT_POLL_INTERVAL` while this screen is open,
        // not just once — see `RecentState::last_fetched`'s doc comment for
        // why a one-shot `Loaded::Idle` gate (every other screen's pattern)
        // isn't enough here. A `Loading`/`Err` state is left alone rather
        // than re-triggered on a timer — a fetch already in flight or one
        // that just failed shouldn't get a second one stacked on top.
        let due = match self.recent.items {
            ui::Loaded::Idle => true,
            ui::Loaded::Ready(_) | ui::Loaded::Err(_) => self
                .recent
                .last_fetched
                .map_or(true, |t| t.elapsed() >= RECENT_POLL_INTERVAL),
            ui::Loaded::Loading => false,
        };
        if due {
            if let Some(server_url) = self.active_server_url() {
                // Only shows a loading spinner on the very first fetch — a
                // background refresh should be invisible unless/until it
                // actually changes something, not flash the list away.
                if matches!(self.recent.items, ui::Loaded::Idle) {
                    self.recent.items = ui::Loaded::Loading;
                }
                self.recent.last_fetched = Some(Instant::now());
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::recordings::fetch_recordings(&server_url).await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::RecordingsLoaded(result));
                });
            }
        }
        // Purely for the channel-logo lookup on list rows — independent
        // of (and not blocking) the recordings fetch above.
        if matches!(self.recent.channels, ui::Loaded::Idle) {
            if let Some(server_url) = self.active_server_url() {
                self.recent.channels = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let mut result = api::live::fetch_channels(&server_url).await;
                    if let Ok(channels) = &mut result {
                        api::live::resolve_station_logo_variants(channels, &server_url).await;
                    }
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::RecentChannelsLoaded(result));
                });
            }
        }
    }

    fn ensure_movies_loaded(&mut self, ctx: &egui::Context) {
        if !matches!(self.movies.items, ui::Loaded::Idle) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.movies.items = ui::Loaded::Loading;
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_movies(&server_url).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::MoviesLoaded(result));
        });
    }

    /// Seeds any channel that doesn't have a genre assigned yet — see
    /// `channel_genres.rs`'s doc comment for why this only ever fills in
    /// *empty* slots. Needs both channels and the guide loaded, and the two
    /// fetches race independently (channels' own fetch also resolves
    /// logo-variant fallbacks, real extra latency that means the guide
    /// reliably finishes *first* in practice) — called from both
    /// `Msg::ChannelsLoaded` and `Msg::GuideLoaded`'s handlers so whichever
    /// one actually completes second is the one that does the seeding.
    fn seed_channel_genres_if_ready(&mut self) {
        let (Some(server_id), ui::Loaded::Ready(channels), ui::Loaded::Ready(guide)) = (
            self.settings.active_server_id.clone(),
            &self.live.channels,
            &self.live.guide,
        ) else {
            return;
        };
        let now = chrono::Utc::now().timestamp();
        let changed = self
            .channel_genres
            .seed_missing(&server_id, channels, guide, now);
        if changed {
            if let Err(e) = self.channel_genres.save() {
                crate::logline!("channel_genres: failed to save: {e}");
            }
        }
    }

    fn ensure_live_loaded(&mut self, ctx: &egui::Context) {
        let active_server_id = self.settings.active_server_id.clone();
        if matches!(self.live.channels, ui::Loaded::Idle) {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                self.live.channels = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let mut result = api::live::fetch_channels(&server_url).await;
                    if let Ok(channels) = &mut result {
                        api::live::resolve_station_logo_variants(channels, &server_url).await;
                    }
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::ChannelsLoaded { server_id, result },
                    );
                });
            }
        }
        if matches!(self.live.guide, ui::Loaded::Idle) {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                self.live.guide = ui::Loaded::Loading;
                let day = self.live.day;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_guide(
                        &server_url,
                        ui::live::GUIDE_DURATION_SECS,
                        ui::live::day_start(day),
                    )
                    .await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideLoaded {
                            server_id,
                            day,
                            result,
                        },
                    );
                });
            }
        }
        if matches!(self.live.jobs, ui::Loaded::Idle) {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                self.live.jobs = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_jobs(&server_url).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideJobsLoaded { server_id, result },
                    );
                });
            }
        }
        if matches!(self.live.rules, ui::Loaded::Idle) {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                self.live.rules = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_rules(&server_url).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideRulesLoaded { server_id, result },
                    );
                });
            }
        }
        if matches!(self.live.recorded, ui::Loaded::Idle) {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                self.live.recorded = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_recorded_status(&server_url).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideRecordedLoaded { server_id, result },
                    );
                });
            }
        }
        if self.live.default_padding.is_none() {
            if let (Some(server_id), Some(server_url)) =
                (active_server_id.clone(), self.active_server_url())
            {
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_default_padding(&server_url).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideDefaultPaddingLoaded { server_id, result },
                    );
                });
            }
        }
        self.discover_history_service(ctx);
        // Entirely optional — only fetched when the user has pointed
        // Settings at a running `guide-history-service` instance.
        if matches!(self.live.history, ui::Loaded::Idle) {
            if let Some(service_url) = self.settings.history_service_url.clone() {
                self.live.history = ui::Loaded::Loading;
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let now = chrono::Utc::now().timestamp();
                    let result = api::guide_history::fetch_history(
                        &service_url,
                        now - ui::live::HISTORY_LOOKBACK_SECS,
                        now,
                    )
                    .await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::GuideHistoryLoaded(result));
                });
            }
        }
    }

    /// Dispatches whatever the Live guide grid/dialog asked for this frame.
    /// Most cases are self-contained UI state changes already applied
    /// in-place by `ui::live::show()`; only the two async-requiring cases
    /// (a series airing lookup, and actually creating a job/pass) need
    /// `App`'s runtime, which is why this exists as a separate step rather
    /// than being handled entirely inside `ui::live`.
    fn handle_live_action(&mut self, ctx: &egui::Context, action: ui::live::LiveAction) {
        use ui::guide_dialog::DialogAction;
        use ui::live::LiveAction;

        match action {
            LiveAction::None => {}
            LiveAction::Play(channel) => self.start_playback_channel(&channel),
            LiveAction::OpenPastRecording { file_id, has_pass } => {
                let Some(server_url) = self.active_server_url() else {
                    return;
                };
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result =
                        api::recordings::fetch_recording_by_id(&server_url, &file_id).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::PastRecordingLoaded { result, has_pass },
                    );
                });
            }
            LiveAction::PlayRecording { file_id } => {
                let Some(server_url) = self.active_server_url() else {
                    return;
                };
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result =
                        api::recordings::fetch_recording_by_id(&server_url, &file_id).await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::PlayFetchedRecording(result));
                });
            }
            LiveAction::LookupSeriesAiring {
                series_id,
                channel,
                time,
            } => {
                let Some(server_url) = self.active_server_url() else {
                    return;
                };
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::fetch_series_airings(&server_url, &series_id).await;
                    async_bridge::send_and_repaint(
                        &tx,
                        &ctx2,
                        Msg::GuideSeriesAiringLoaded {
                            channel,
                            time,
                            result,
                        },
                    );
                });
            }
            LiveAction::Dialog(DialogAction::None) | LiveAction::Dialog(DialogAction::Close) => {}
            LiveAction::Dialog(DialogAction::Record {
                name,
                time,
                duration,
                channels,
                airing,
            }) => {
                let Some(server_url) = self.active_server_url() else {
                    return;
                };
                if let Some(d) = self.live.dialog.as_mut() {
                    d.busy = true;
                    d.message = None;
                }
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::create_job(
                        &server_url,
                        &name,
                        time,
                        duration,
                        &channels,
                        airing,
                    )
                    .await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::GuideJobCreated(result));
                });
            }
            LiveAction::Dialog(DialogAction::CreatePass {
                name,
                image,
                series_id,
                new_only,
                pad_start,
                pad_end,
            }) => {
                let Some(server_url) = self.active_server_url() else {
                    return;
                };
                if let Some(d) = self.live.dialog.as_mut() {
                    d.busy = true;
                    d.message = None;
                }
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::guide::create_pass(
                        &server_url,
                        &name,
                        image.as_deref(),
                        &series_id,
                        new_only,
                        pad_start,
                        pad_end,
                    )
                    .await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::GuidePassCreated(result));
                });
            }
        }
    }

    /// Loads all four search corpora up front the first time the Search
    /// screen is visited — matches the old app's "load everything on
    /// mount, filter client-side" design (no server-side search endpoint
    /// exists to call instead).
    fn ensure_search_loaded(&mut self, ctx: &egui::Context) {
        if !matches!(self.search.shows, ui::Loaded::Idle) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.search.shows = ui::Loaded::Loading;
        self.search.episodes = ui::Loaded::Loading;
        self.search.movies = ui::Loaded::Loading;
        self.search.videos = ui::Loaded::Loading;

        let tx = self.bridge.tx.clone();
        let ctx2 = ctx.clone();
        let url = server_url.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_shows(&url).await;
            async_bridge::send_and_repaint(&tx, &ctx2, Msg::SearchShowsLoaded(result));
        });

        let tx = self.bridge.tx.clone();
        let ctx2 = ctx.clone();
        let url = server_url.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_all_episodes(&url).await;
            async_bridge::send_and_repaint(&tx, &ctx2, Msg::SearchEpisodesLoaded(result));
        });

        let tx = self.bridge.tx.clone();
        let ctx2 = ctx.clone();
        let url = server_url.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_movies(&url).await;
            async_bridge::send_and_repaint(&tx, &ctx2, Msg::SearchMoviesLoaded(result));
        });

        let tx = self.bridge.tx.clone();
        let ctx2 = ctx.clone();
        let url = server_url;
        self.bridge.runtime.spawn(async move {
            let result = api::library::fetch_all_videos(&url).await;
            async_bridge::send_and_repaint(&tx, &ctx2, Msg::SearchVideosLoaded(result));
        });
    }

    fn ensure_library_loaded(&mut self, ctx: &egui::Context) {
        if !matches!(self.library.groups, ui::Loaded::Idle) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.library.groups = ui::Loaded::Loading;
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::library::fetch_video_groups(&server_url).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::VideoGroupsLoaded(result));
        });
    }

    fn ensure_videos_loaded(&mut self, ctx: &egui::Context, group_id: &str) {
        if self.library.videos_group_id.as_deref() == Some(group_id) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.library.videos = ui::Loaded::Loading;
        self.library.videos_group_id = Some(group_id.to_string());
        let group_id = group_id.to_string();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::library::fetch_videos(&server_url, &group_id).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::VideosLoaded { group_id, result });
        });
    }

    fn ensure_collections_loaded(&mut self, ctx: &egui::Context) {
        if !matches!(self.collections.collections, ui::Loaded::Idle) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.collections.collections = ui::Loaded::Loading;
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::collections::fetch_collections(&server_url).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::CollectionsLoaded(result));
        });
    }

    fn ensure_collection_shows_loaded(&mut self, ctx: &egui::Context, collection_id: &str) {
        if self.collections.shows_collection_id.as_deref() == Some(collection_id) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.collections.shows = ui::Loaded::Loading;
        self.collections.shows_collection_id = Some(collection_id.to_string());
        let collection_id = collection_id.to_string();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result =
                api::collections::fetch_collection_shows(&server_url, &collection_id).await;
            async_bridge::send_and_repaint(
                &tx,
                &ctx,
                Msg::CollectionShowsLoaded {
                    collection_id,
                    result,
                },
            );
        });
    }

    fn ensure_tv_shows_loaded(&mut self, ctx: &egui::Context) {
        if !matches!(self.tv_shows.shows, ui::Loaded::Idle) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.tv_shows.shows = ui::Loaded::Loading;
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_shows(&server_url).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::ShowsLoaded(result));
        });
    }

    /// Fetches episodes whenever the selected show (driven by
    /// `Screen::TvShows.show_id`) differs from whichever show
    /// `tv_shows.episodes` currently holds data for.
    fn ensure_episodes_loaded(&mut self, ctx: &egui::Context, show_id: &str) {
        if self.tv_shows.episodes_show_id.as_deref() == Some(show_id) {
            return;
        }
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        self.tv_shows.episodes = ui::Loaded::Loading;
        self.tv_shows.episodes_show_id = Some(show_id.to_string());
        let show_id = show_id.to_string();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::fetch_episodes(&server_url, &show_id).await;
            async_bridge::send_and_repaint(&tx, &ctx, Msg::EpisodesLoaded { show_id, result });
        });
    }

    /// Optimistic watched-toggle: flips the local cache immediately, fires
    /// the mutation, and rolls back on failure via `Msg::WatchedToggled` in
    /// `drain_messages` — matches the old app's `toggleWatched` exactly.
    fn toggle_watched(&mut self, ctx: &egui::Context, id: &str, new_watched: bool) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        patch_watched(&mut self.tv_shows.episodes, id, new_watched);
        patch_watched(&mut self.recent.items, id, new_watched);
        patch_watched(&mut self.movies.items, id, new_watched);

        let id_owned = id.to_string();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::set_watched(&server_url, &id_owned, new_watched).await;
            async_bridge::send_and_repaint(
                &tx,
                &ctx,
                Msg::WatchedToggled {
                    id: id_owned,
                    watched: new_watched,
                    result,
                },
            );
        });
    }

    /// Bulk Mark Watched / Unwatched. Applied to the lists at once, like a
    /// single toggle, then sent one at a time in a single background task
    /// rather than all at once — a show's worth of requests would otherwise
    /// hit the DVR together. Each result goes through the same
    /// `Msg::WatchedToggled` handling (rollback, error banner) as a single
    /// toggle.
    fn set_watched_many(&mut self, ctx: &egui::Context, ids: Vec<String>, watched: bool) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        for id in &ids {
            patch_watched(&mut self.tv_shows.episodes, id, watched);
            patch_watched(&mut self.recent.items, id, watched);
            patch_watched(&mut self.movies.items, id, watched);
        }
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            for id in ids {
                let result = api::recordings::set_watched(&server_url, &id, watched).await;
                async_bridge::send_and_repaint(
                    &tx,
                    &ctx,
                    Msg::WatchedToggled {
                        id,
                        watched,
                        result,
                    },
                );
            }
        });
    }

    /// Bulk Trash, one recording at a time in a single background task (see
    /// `set_watched_many`). Each result goes through `Msg::Trashed`, so the
    /// cards disappear one by one as the DVR confirms each.
    fn trash_many(&mut self, ctx: &egui::Context, ids: Vec<String>) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            for id in ids {
                let result = api::recordings::trash_recording(&server_url, &id).await;
                async_bridge::send_and_repaint(&tx, &ctx, Msg::Trashed { id, result });
            }
        });
    }

    /// Drops a deleted video from the Videos screen's cached list, lowers
    /// its group's count, and clears it as the selection.
    fn remove_library_video(&mut self, id: &str) {
        let ui::Loaded::Ready(videos) = &mut self.library.videos else {
            return;
        };
        let Some(pos) = videos.iter().position(|v| v.id == id) else {
            return;
        };
        let video = videos.remove(pos);
        if let (Some(group_id), ui::Loaded::Ready(groups)) =
            (&video.video_group_id, &mut self.library.groups)
        {
            if let Some(group) = groups.iter_mut().find(|g| &g.id == group_id) {
                group.video_count = group.video_count.saturating_sub(1);
            }
        }
        if let Screen::Library { video_id, .. } = &mut self.screen {
            if video_id.as_deref() == Some(id) {
                *video_id = None;
            }
        }
    }

    fn trash(&mut self, ctx: &egui::Context, id: &str) {
        let Some(server_url) = self.active_server_url() else {
            return;
        };
        let id_owned = id.to_string();
        let tx = self.bridge.tx.clone();
        let ctx = ctx.clone();
        self.bridge.runtime.spawn(async move {
            let result = api::recordings::trash_recording(&server_url, &id_owned).await;
            async_bridge::send_and_repaint(
                &tx,
                &ctx,
                Msg::Trashed {
                    id: id_owned,
                    result,
                },
            );
        });
    }

    /// The sidebar is an icon rail when the user collapsed it, and always
    /// outside the Wide class. The saved preference is never overwritten by
    /// the width class.
    fn sidebar_collapsed_now(&self, ctx: &egui::Context) -> bool {
        self.settings.sidebar_collapsed
            || ui::layout::width_class(ctx) != ui::layout::WidthClass::Wide
    }

    fn toggle_sidebar_preference(&mut self) {
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        if let Err(e) = self.settings.save() {
            eprintln!("settings: failed to save: {e}");
        }
    }

    /// Screens in sidebar order, for the `1`..`8` keys.
    fn screen_for_index(index: usize) -> Option<Screen> {
        Some(match index {
            0 => Screen::Recent,
            1 => Screen::Live,
            2 => Screen::tv_shows(),
            3 => Screen::movies(),
            4 => Screen::library(),
            5 => Screen::collections(),
            6 => Screen::Downloads,
            7 => Screen::Search,
            _ => return None,
        })
    }

    /// Applies the shell-level keys (see `ui::nav`). Returns true when `?`
    /// should toggle the shortcuts overlay.
    fn handle_global_keys(&mut self, ctx: &egui::Context) -> bool {
        use ui::nav::GlobalKey;
        let mut toggle_help = false;
        match ui::nav::global_keys(ctx) {
            Some(GlobalKey::Goto(i)) => {
                if let Some(screen) = Self::screen_for_index(i) {
                    self.screen = screen;
                }
            }
            Some(GlobalKey::Settings) => self.screen = Screen::Settings,
            Some(GlobalKey::Search) => {
                // Live has its own guide search; everything else goes to the
                // Search screen.
                if !matches!(self.screen, Screen::Live | Screen::Search) {
                    self.screen = Screen::Search;
                }
                ui::nav::request_search_focus(ctx);
            }
            Some(GlobalKey::ToggleSidebar) => {
                if ui::layout::width_class(ctx) == ui::layout::WidthClass::Wide {
                    self.toggle_sidebar_preference();
                }
            }
            Some(GlobalKey::Help) => toggle_help = true,
            None => {}
        }
        // `?` also works over the player and while the overlay is open
        // (where `global_keys` is gated off).
        if !toggle_help && (self.show_shortcuts || self.player_open()) {
            toggle_help = ctx.input_mut(|i| {
                let pos = i
                    .events
                    .iter()
                    .position(|e| matches!(e, egui::Event::Text(t) if t == "?"));
                pos.map(|p| i.events.remove(p)).is_some()
            });
        }
        toggle_help
    }

    /// True while the player overlay covers the main window (not when it is
    /// popped out into its own PIP window).
    fn player_open(&self) -> bool {
        self.now_playing.is_some() && self.player.is_ok() && !self.player_pip
    }

    /// One sidebar row: Nerd Font glyph plus label, 36px tall, full panel
    /// width. Collapsed shows the glyph only, centered, with the label as a
    /// tooltip. The active row gets the selection fill, the accent bar on its
    /// leading edge and accent-colored glyph/text; hover gets `raised`.
    ///
    /// `key` is what `Screen::nav_label()` reports for the active-row match;
    /// `label` is the sentence-case text shown.
    ///
    /// The row is painted by hand rather than with `egui::Button` so its text
    /// is laid out as a single truncated row (never wrapped): a wrapping
    /// label reports a larger wanted width than it was given, which is the
    /// panel-width feedback loop described at the `SidePanel` in `update`.
    fn nav_button(
        &mut self,
        ui: &mut egui::Ui,
        glyph: &str,
        key: &'static str,
        label: &'static str,
        target: Screen,
    ) {
        let p = theme::palette();
        let collapsed = self.sidebar_collapsed_now(ui.ctx());
        let selected = self.screen.nav_label() == key;
        let (rect, resp) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), SIDEBAR_ROW_HEIGHT),
            egui::Sense::click(),
        );
        resp.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
        });
        if ui.is_rect_visible(rect) {
            let painter = ui.painter();
            let r = theme::small_radius();
            if selected {
                painter.rect_filled(rect, r, p.selection);
                ui::kit::accent_bar(painter, rect);
            } else if resp.hovered() || resp.has_focus() {
                painter.rect_filled(rect, r, p.raised);
            }
            if resp.has_focus() {
                painter.rect_stroke(rect, r, egui::Stroke::new(1.0_f32, p.accent));
            }
            let color = if selected { p.accent } else { p.fg };
            let glyph_font = egui::FontId::proportional(SIDEBAR_GLYPH_SIZE);
            if collapsed {
                painter.text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    glyph,
                    glyph_font,
                    color,
                );
            } else {
                let glyph_x = rect.left() + SIDEBAR_ROW_PAD + SIDEBAR_GLYPH_SIZE * 0.5;
                painter.text(
                    egui::pos2(glyph_x, rect.center().y),
                    egui::Align2::CENTER_CENTER,
                    glyph,
                    glyph_font,
                    color,
                );
                let text_x = rect.left() + SIDEBAR_ROW_PAD + SIDEBAR_GLYPH_SIZE + SIDEBAR_GLYPH_GAP;
                let mut job = egui::text::LayoutJob::simple_singleline(
                    label.to_string(),
                    egui::TextStyle::Body.resolve(ui.style()),
                    color,
                );
                job.wrap = egui::text::TextWrapping {
                    max_width: (rect.right() - SIDEBAR_ROW_PAD - text_x).max(0.0),
                    max_rows: 1,
                    break_anywhere: true,
                    overflow_character: Some('…'),
                };
                let galley = painter.layout_job(job);
                painter.galley(
                    egui::pos2(text_x, rect.center().y - galley.size().y * 0.5),
                    galley,
                    color,
                );
            }
        }
        let resp = if collapsed {
            resp.on_hover_text(label)
        } else {
            resp
        };
        if resp.clicked() {
            self.screen = target;
            resp.request_focus();
        }
    }

    /// Width the expanded sidebar needs: the widest label plus glyph and
    /// padding, computed from the font (not from last frame's panel width)
    /// so it can't feed back on itself.
    fn sidebar_expanded_width(ctx: &egui::Context) -> f32 {
        let font = egui::FontId::proportional(13.0);
        let widest = ctx.fonts(|f| {
            NAV_LABELS
                .iter()
                .map(|l| {
                    f.layout_no_wrap(l.to_string(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                })
                .fold(0.0_f32, f32::max)
        });
        let row = SIDEBAR_ROW_PAD * 2.0 + SIDEBAR_GLYPH_SIZE + SIDEBAR_GLYPH_GAP + widest;
        // Panel inner margin (8 each side) plus the 1px border.
        (row + 17.0).max(176.0)
    }

    /// `toggle` (from `handle_global_keys`, the `?` key) shows or hides a
    /// centered list of the keyboard shortcuts; Esc closes it. egui 0.29 has
    /// no `egui::Modal`, so this is a dimmed full-screen `Area` plus a panel
    /// `Area` on top. The panel is capped to the window (width - 32,
    /// height - 32) and scrolls, so it fits Compact windows.
    fn shortcuts_overlay(&mut self, ctx: &egui::Context, toggle: bool) {
        if toggle {
            self.show_shortcuts = !self.show_shortcuts;
        } else if self.show_shortcuts
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.show_shortcuts = false;
        }
        if !self.show_shortcuts {
            return;
        }

        let p = theme::palette();
        let screen = ctx.screen_rect();
        let backdrop = egui::Area::new(egui::Id::new("shortcuts_backdrop"))
            .order(egui::Order::Foreground)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let resp = ui.allocate_response(screen.size(), egui::Sense::click());
                ui.painter()
                    .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(150));
                resp
            });
        if backdrop.inner.clicked() {
            self.show_shortcuts = false;
        }

        let kb = self.settings.keybindings.clone();
        let skip = self.settings.skip_intervals;
        let s = |v: &[&str]| -> Vec<String> { v.iter().map(|k| k.to_string()).collect() };
        let bound = |v: &[String]| -> Vec<String> { v.iter().map(|b| key_display(b)).collect() };
        type Rows = Vec<(String, Vec<String>)>;
        let anywhere: Rows = vec![
            (
                "Recent, Live, TV shows, Movies, Videos, Collections, Downloads, Search".into(),
                s(&["1", "-", "8"]),
            ),
            ("Settings".into(), s(&[","])),
            ("Search".into(), s(&["/"])),
            (
                "Collapse or expand the sidebar (wide windows)".into(),
                s(&["["]),
            ),
            ("Show or hide this list".into(), s(&["?"])),
            ("Move between controls".into(), s(&["Tab", "Shift + Tab"])),
            ("Press the focused control".into(), s(&["Enter", "Space"])),
        ];
        let lists: Rows = vec![
            ("Move the cursor".into(), s(&["j", "k", "↓", "↑"])),
            ("First or last".into(), s(&["g", "G", "Home", "End"])),
            ("Move a page".into(), s(&["PgUp", "PgDn"])),
            ("Open: focus the details".into(), s(&["Enter", "l", "→"])),
            (
                "Back: focus the list".into(),
                s(&["Esc", "h", "←", "Backspace"]),
            ),
            ("Play the item under the cursor".into(), s(&["p"])),
            ("Toggle watched".into(), s(&["w"])),
            ("Delete".into(), s(&["d", "x", "Delete"])),
        ];
        let guide: Rows = vec![
            ("Previous or next channel".into(), s(&["j", "k", "↑", "↓"])),
            ("Previous or next program".into(), s(&["h", "l", "←", "→"])),
            ("Jump to now".into(), s(&["t"])),
            (
                "Previous or next day".into(),
                s(&["Shift + [", "Shift + ]"]),
            ),
            ("Program details".into(), s(&["Enter"])),
            ("Watch the channel live".into(), s(&["p"])),
        ];
        let settings: Rows = vec![
            ("Edit or press the control".into(), s(&["Enter", "Space"])),
            ("Finish editing".into(), s(&["Esc", "Enter", "Tab"])),
            ("Add a server or target".into(), s(&["a"])),
            ("Test the server or target".into(), s(&["t"])),
            ("Use the server".into(), s(&["u"])),
            ("Remove (press twice)".into(), s(&["d", "x", "Delete"])),
            ("Reset keys or captions".into(), s(&["r"])),
        ];
        let player: Rows = vec![
            ("Play or pause".into(), bound(&kb.play_pause)),
            (
                format!("Skip forward {}s", skip.skip_forward),
                bound(&kb.skip_forward),
            ),
            (
                format!("Skip back {}s", skip.skip_back),
                bound(&kb.skip_back),
            ),
            (
                format!("Fast forward {}s", skip.fast_forward),
                bound(&kb.fast_forward),
            ),
            (
                format!("Fast reverse {}s", skip.fast_reverse),
                bound(&kb.fast_reverse),
            ),
            ("Close the player".into(), bound(&kb.close)),
        ];

        let max_w = (screen.width() - 32.0).max(120.0);
        let margin = 20.0_f32.min(max_w / 8.0);
        let content_w = (440.0_f32).min(max_w - margin * 2.0).max(100.0);
        let stacked = content_w < 360.0;
        egui::Area::new(egui::Id::new("shortcuts_panel"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                egui::Frame::none()
                    .fill(p.raised)
                    .stroke(egui::Stroke::new(1.0_f32, p.border))
                    .rounding(p.radius)
                    .inner_margin(egui::Margin::same(margin))
                    .show(ui, |ui| {
                        ui.set_width(content_w);
                        ui.label(
                            egui::RichText::new("Keyboard shortcuts")
                                .font(theme::bold(16.0))
                                .color(p.fg),
                        );
                        egui::ScrollArea::vertical()
                            .id_salt("shortcuts_scroll")
                            .auto_shrink([false, true])
                            .max_height((screen.height() - 32.0 - margin * 2.0 - 56.0).max(80.0))
                            .show(ui, |ui| {
                                for (i, (title, rows)) in [
                                    ("Anywhere", &anywhere),
                                    ("Lists and panes", &lists),
                                    ("Live guide", &guide),
                                    ("Settings", &settings),
                                    ("While playing", &player),
                                ]
                                .into_iter()
                                .enumerate()
                                {
                                    ui::kit::section(ui, title);
                                    shortcut_rows(ui, i, rows, stacked);
                                }
                            });
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new("Esc or ? to close")
                                .text_style(egui::TextStyle::Small)
                                .color(p.fg_muted),
                        );
                    });
            });
    }

    fn settings_screen(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let action =
            ui::settings::show(ui, &mut self.settings_ui, &mut self.settings, &self.deploys);
        self.apply_settings_action(ctx, action);

        ui.add_space(8.0);
        ui.collapsing("Player test panel", |ui| {
            self.player_test_panel(ui, ctx);
        });
    }

    fn apply_settings_action(&mut self, ctx: &egui::Context, action: ui::settings::SettingsAction) {
        if let Some((server_id, url)) = action.probe_server {
            let tx = self.bridge.tx.clone();
            let probe_ctx = ctx.clone();
            self.bridge.runtime.spawn(async move {
                let reachable = api::client::probe_url(&url, Duration::from_millis(2500)).await;
                async_bridge::send_and_repaint(
                    &tx,
                    &probe_ctx,
                    Msg::ProbeResult {
                        server_id,
                        reachable,
                    },
                );
            });
        }
        if action.settings_changed {
            let result = self.settings.save().map_err(|e| e.to_string());
            if let Err(e) = &result {
                crate::logline!("settings: failed to save: {e}");
            }
            self.settings_ui.save_finished(result);
        }
        if let Some(id) = action.switch_server {
            self.switch_active_server(ctx, id);
        }
        if let Some(url) = action.probe_history_service {
            let tx = self.bridge.tx.clone();
            let probe_ctx = ctx.clone();
            self.bridge.runtime.spawn(async move {
                let result = api::guide_history::probe(&url).await;
                async_bridge::send_and_repaint(
                    &tx,
                    &probe_ctx,
                    Msg::HistoryServiceProbeResult(result),
                );
            });
        }
        if let Some((id, target)) = action.test_deploy_target {
            self.deploys.test_connection(id, target);
        }
        if let Some((id, target)) = action.run_deploy_target {
            self.deploys.deploy(id, target);
        }
        if let Some((id, target)) = action.check_deploy_status {
            self.deploys.check_status(id, target);
        }
        if let Some((id, target)) = action.remove_deploy_target {
            self.deploys.remove(id, target);
        }
        if action.reset_channel_genres {
            self.channel_genres.reset();
            if let Err(e) = self.channel_genres.save() {
                eprintln!("channel_genres: failed to save after reset: {e}");
            }
        }
    }

    fn player_test_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            ui.label("Manifest/stream URL:");
            ui.add(egui::TextEdit::singleline(&mut self.test_manifest_url).desired_width(500.0));
            let play_clicked = ui.button("Play").clicked();
            match &self.player {
                Ok(player) => {
                    if play_clicked && !self.test_manifest_url.trim().is_empty() {
                        player.load_url(self.test_manifest_url.trim());
                        self.test_loaded_url = Some(self.test_manifest_url.trim().to_string());
                    }
                    if ui
                        .button(if player.paused() { "Resume" } else { "Pause" })
                        .clicked()
                    {
                        player.set_pause(!player.paused());
                    }
                    ui.label("sid:");
                    ui.add(egui::DragValue::new(&mut self.test_sid).range(0..=8));
                    if ui.button("Apply").clicked() {
                        player.set_sid(self.test_sid);
                    }
                }
                Err(e) => {
                    ui.colored_label(theme::palette().danger, format!("Player unavailable: {e}"));
                }
            }
        });

        if let (Ok(player), Some(loaded)) = (&self.player, &self.test_loaded_url) {
            let pos = player.position_secs().unwrap_or(0.0);
            let dur = player.duration_secs().unwrap_or(0.0);
            ui.label(format!(
                "Loaded: {loaded}  —  {pos:.2}s / {dur:.2}s  —  {}",
                if player.paused() { "paused" } else { "playing" }
            ));

            let (rect, _response) =
                ui.allocate_exact_size(egui::vec2(640.0, 360.0), egui::Sense::hover());
            ui.painter()
                .add(crate::player::paint_callback(player, rect, ctx));
            ctx.request_repaint();
        }
    }
}

impl eframe::App for App {
    /// A valid edit still sitting in a Settings field is saved on the way out.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Let go of the PIP window's handle on the player so it is freed
        // with the app, while the GL context is still current.
        ui::player_overlay::clear_pip_shared(&self.pip_shared);
        let action = self.settings_ui.flush(&mut self.settings);
        if let Some(id) = &action.switch_server {
            self.settings.active_server_id = Some(id.clone());
        }
        if action.settings_changed || action.switch_server.is_some() {
            if let Err(e) = self.settings.save() {
                crate::logline!("settings: failed to save: {e}");
            }
        }
    }

    /// Keyboard navigation hides the mouse's hover: a key press tells egui
    /// the pointer has left, so no row under a resting mouse keeps its hover
    /// fill (and the cursor hides). Moving the mouse brings it all back; a
    /// click or wheel scroll without movement first puts the pointer back
    /// where it was, so it lands on what's under it.
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        let mut moved_to = None;
        let mut pointer_used = false;
        let mut key_pressed = false;
        for event in &raw.events {
            match event {
                egui::Event::PointerMoved(pos) => moved_to = Some(*pos),
                egui::Event::PointerButton { .. } | egui::Event::MouseWheel { .. } => {
                    pointer_used = true
                }
                egui::Event::Key { pressed: true, .. } => key_pressed = true,
                _ => {}
            }
        }
        if let Some(pos) = moved_to {
            self.last_pointer = Some(pos);
            self.keyboard_mode = false;
        } else if pointer_used {
            if self.keyboard_mode {
                if let Some(pos) = self.last_pointer {
                    raw.events.insert(0, egui::Event::PointerMoved(pos));
                }
            }
            self.keyboard_mode = false;
        } else if key_pressed {
            if !self.keyboard_mode {
                raw.events.push(egui::Event::PointerGone);
            }
            self.keyboard_mode = true;
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        frame_log(ctx, "main");
        self.drain_messages(ctx);
        if self.keyboard_mode {
            ctx.set_cursor_icon(egui::CursorIcon::None);
        }

        // Keyboard gating for the shell and every screen (see `ui::nav`).
        // A stale one-shot search-focus request must not outlive its frame.
        ui::nav::take_search_focus(ctx);
        ui::nav::set_player_open(ctx, self.player_open());
        ui::nav::set_modal_open(ctx, self.show_shortcuts || self.file_info.is_some());
        let toggle_help = self.handle_global_keys(ctx);

        // Applied unconditionally every frame rather than only on change —
        // cheap and idempotent, and avoids needing a separate "did the
        // settings screen just change this" signal for two fields that live
        // entirely outside egui's own widget state.
        theme::tick(ctx, self.settings.theme);
        let playing = self.now_playing.is_some()
            && matches!(&self.player, Ok(p) if !p.paused() && !p.eof_reached());
        self.sleep_inhibit.set(playing);
        if let Ok(player) = &self.player {
            if self.applied_caption_style != Some(self.settings.caption_style) {
                player.apply_caption_style(&self.settings.caption_style);
                self.applied_caption_style = Some(self.settings.caption_style);
            }
        }
        // Only on change: any viewport command schedules a repaint, so
        // sending it every frame would keep the app rendering forever.
        let on_top = self.settings.window_always_on_top;
        if self.applied_on_top != Some(on_top) {
            self.applied_on_top = Some(on_top);
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(if on_top {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            }));
        }

        // Width: the old panel auto-sized itself from content each frame
        // (egui's `SidePanel` stores its rendered width and starts the next
        // frame from it), which only works while nothing in the panel
        // stretches to the *available* width. Rows are now full-width, so
        // the width is computed up front from the widest label's font
        // metrics instead (`sidebar_expanded_width`) and applied with
        // `exact_width` — still content-driven, still collapsing to
        // glyph-width and expanding back automatically, but with no
        // feedback loop: nothing inside reads last frame's panel width to
        // decide how wide to be. Row text is truncated, never wrapped, for
        // the same reason (a wrapping label reports a wanted width larger
        // than it was given).
        let class = ui::layout::width_class(ctx);
        let wide = class == ui::layout::WidthClass::Wide;
        let sidebar_collapsed = self.sidebar_collapsed_now(ctx);
        let sidebar_width = if sidebar_collapsed {
            SIDEBAR_COLLAPSED_WIDTH
        } else {
            Self::sidebar_expanded_width(ctx)
        };
        let pal = theme::palette();
        let sidebar = egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(sidebar_width)
            .frame(
                egui::Frame::none()
                    .fill(pal.surface)
                    .inner_margin(egui::Margin::symmetric(8.0, 12.0)),
            )
            .show(ctx, |ui| {
                let collapsed = sidebar_collapsed;
                ui.spacing_mut().item_spacing.y = 2.0;
                // The collapse toggle only means something in Wide windows;
                // elsewhere the rail is forced.
                if wide {
                    ui.horizontal(|ui| {
                        if !collapsed {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new("DVRDesk")
                                        .font(theme::bold(15.0))
                                        .color(pal.fg),
                                )
                                .truncate(),
                            );
                        }
                        let (toggle_icon, hover) = if collapsed {
                            (ui::kit::icon::MENU, "Expand menu")
                        } else {
                            (ui::kit::icon::COLLAPSE, "Collapse menu")
                        };
                        let layout = if collapsed {
                            egui::Layout::left_to_right(egui::Align::Center)
                        } else {
                            egui::Layout::right_to_left(egui::Align::Center)
                        };
                        ui.with_layout(layout, |ui| {
                            if ui::kit::icon_button(ui, toggle_icon, hover).clicked() {
                                self.toggle_sidebar_preference();
                            }
                        });
                    });
                }
                ui.add_space(8.0);

                if !collapsed && !self.settings.servers.is_empty() {
                    let current_name = self
                        .settings
                        .active_server_id
                        .as_deref()
                        .and_then(|id| self.settings.servers.iter().find(|s| s.id == id))
                        .map(|s| s.name.clone())
                        .unwrap_or_else(|| "Select server".to_string());
                    let mut switch_to: Option<String> = None;
                    egui::ComboBox::from_id_salt("sidebar_server")
                        .width(ui.available_width())
                        .selected_text(format!("{}  {current_name}", ui::kit::icon::SERVER))
                        .show_ui(ui, |ui| {
                            for server in &self.settings.servers {
                                let selected = self.settings.active_server_id.as_deref()
                                    == Some(server.id.as_str());
                                if ui.selectable_label(selected, &server.name).clicked() {
                                    switch_to = Some(server.id.clone());
                                }
                            }
                        });
                    if let Some(id) = switch_to {
                        self.switch_active_server(ctx, id);
                    }
                    ui.add_space(8.0);
                }

                use ui::kit::icon;
                self.nav_button(ui, icon::RECENT, "Recent", "Recent", Screen::Recent);
                self.nav_button(ui, icon::LIVE, "Live", "Live", Screen::Live);
                self.nav_button(ui, icon::TV, "TV Shows", "TV shows", Screen::tv_shows());
                self.nav_button(ui, icon::MOVIE, "Movies", "Movies", Screen::movies());
                self.nav_button(ui, icon::VIDEO, "Videos", "Videos", Screen::library());
                self.nav_button(
                    ui,
                    icon::COLLECTION,
                    "Collections",
                    "Collections",
                    Screen::collections(),
                );
                self.nav_button(
                    ui,
                    icon::DOWNLOAD,
                    "Downloads",
                    "Downloads",
                    Screen::Downloads,
                );
                self.nav_button(ui, icon::SEARCH, "Search", "Search", Screen::Search);

                // Settings sits at the bottom of the sidebar.
                ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                    self.nav_button(ui, icon::SETTINGS, "Settings", "Settings", Screen::Settings);
                });
            });
        // 1px border on the sidebar's right edge only.
        let edge = sidebar.response.rect;
        ctx.layer_painter(egui::LayerId::new(
            egui::Order::Background,
            egui::Id::new("sidebar_border"),
        ))
        .rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(edge.right() - 1.0, edge.top()),
                edge.right_bottom(),
            ),
            0.0,
            pal.border,
        );

        if matches!(self.screen, Screen::Recent) {
            self.ensure_recent_loaded(ctx);
        }
        let tv_shows_show_id = match &self.screen {
            Screen::TvShows { show_id, .. } => Some(show_id.clone()),
            _ => None,
        };
        if let Some(show_id) = tv_shows_show_id {
            self.ensure_tv_shows_loaded(ctx);
            if let Some(show_id) = show_id {
                self.ensure_episodes_loaded(ctx, &show_id);
            }
        }
        if matches!(self.screen, Screen::Movies { .. }) {
            self.ensure_movies_loaded(ctx);
        }
        let library_group_id = match &self.screen {
            Screen::Library { group_id, .. } => Some(group_id.clone()),
            _ => None,
        };
        if let Some(group_id) = library_group_id {
            self.ensure_library_loaded(ctx);
            if let Some(group_id) = group_id {
                self.ensure_videos_loaded(ctx, &group_id);
            }
        }
        let collections_id = match &self.screen {
            Screen::Collections { collection_id, .. } => Some(collection_id.clone()),
            _ => None,
        };
        if let Some(collection_id) = collections_id {
            self.ensure_collections_loaded(ctx);
            if let Some(collection_id) = collection_id {
                // Only a "shows" collection has content this app knows how
                // to fetch/render yet (see `api/collections.rs`'s doc
                // comment) — avoid firing a fetch for a type `ui/
                // collections.rs` will just show a "not supported" message
                // for anyway.
                let is_shows = matches!(&self.collections.collections, ui::Loaded::Ready(list)
                    if list.iter().any(|c| c.id == collection_id && c.collection_type == "shows"));
                if is_shows {
                    self.ensure_collection_shows_loaded(ctx, &collection_id);
                }
            }
        }
        if matches!(self.screen, Screen::Search) {
            self.ensure_search_loaded(ctx);
            // For Search's "On TV" matches.
            self.ensure_live_loaded(ctx);
        }
        if matches!(self.screen, Screen::Live) {
            self.ensure_live_loaded(ctx);
        }

        // Before the player overlay and screens read input, so Esc closing
        // the shortcuts doesn't also close the player.
        self.shortcuts_overlay(ctx, toggle_help);
        ui::nav::set_modal_open(ctx, self.show_shortcuts);

        let mut toggle_watched_action: Option<(String, bool)> = None;
        let mut trash_action: Option<String> = None;
        let mut download_action: Option<api::types::Recording> = None;
        let mut download_play_action: Option<String> = None;
        let mut watched_many_action: Option<(Vec<String>, bool)> = None;
        let mut trash_many_action: Option<Vec<String>> = None;
        let mut file_info_action: Option<(ui::recording_detail::FileInfo, api::types::Recording)> =
            None;
        let mut play_video: Option<api::types::Video> = None;
        let mut live_action = ui::live::LiveAction::None;

        // Keyboard list navigation deliberately relies on egui's own
        // built-in Tab-focus system rather than a custom arrow-key scheme —
        // a first attempt at the latter conflicted with egui's internal
        // handling in ways `InputState::consume_key` couldn't suppress
        // (egui's own Tab/focus movement apparently doesn't go through the
        // consumable-key API at all). egui already provides everything
        // needed here for free: Tab/Shift+Tab cycles focusable widgets in
        // creation order (sidebar, then the current screen's list, matching
        // the natural visual order), and a focused clickable widget's
        // `Response::clicked()` already returns true on Enter/Space — no
        // custom activation logic needed. Each screen calls
        // `response.request_focus()` on click so mouse and keyboard focus
        // stay in sync (previously out of sync: click set this app's own
        // selection highlight but not egui's separate focus-border one).

        // The docked player covers the whole window, so the screen behind it
        // is not laid out at all: re-running a library grid for every video
        // frame cost ~6 ms of CPU each (about 90% of a core at 60 fps).
        let player_covers = self.player_open();
        let play_rec = egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(pal.bg).inner_margin(match class {
                ui::layout::WidthClass::Compact => egui::Margin::symmetric(12.0, 10.0),
                ui::layout::WidthClass::Medium => egui::Margin::symmetric(16.0, 12.0),
                ui::layout::WidthClass::Wide => egui::Margin::symmetric(20.0, 16.0),
            }))
            .show(ctx, |ui| {
                if player_covers {
                    return None;
                }
                if !self.update_dismissed {
                    if let Some(info) = &self.update_info {
                        let version = info.version.clone();
                        let url = info.url.clone();
                        egui::Frame::none()
                            .fill(pal.accent.gamma_multiply(0.15))
                            .inner_margin(6.0)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(format!(
                                        "New version available: {version} (current: v{})",
                                        env!("CARGO_PKG_VERSION")
                                    ));
                                    ui.hyperlink_to("View release", &url);
                                    if ui::kit::icon_button(ui, ui::kit::icon::CLOSE, "Dismiss")
                                        .clicked()
                                    {
                                        self.update_dismissed = true;
                                    }
                                });
                            });
                        ui.add_space(4.0);
                    }
                }
                if let Some(error) = self.error_notice.clone() {
                    egui::Frame::none()
                        .fill(pal.danger.gamma_multiply(0.15))
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(&error);
                                if ui::kit::icon_button(ui, ui::kit::icon::CLOSE, "Dismiss")
                                    .clicked()
                                {
                                    self.error_notice = None;
                                }
                            });
                        });
                    ui.add_space(4.0);
                }
                if let Some(notice) = self.pending_pass_notice.clone() {
                    egui::Frame::none()
                        .fill(pal.warn.gamma_multiply(0.15))
                        .inner_margin(6.0)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(&notice);
                                if ui::kit::icon_button(ui, ui::kit::icon::CLOSE, "Dismiss")
                                    .clicked()
                                {
                                    self.pending_pass_notice = None;
                                }
                            });
                        });
                    ui.add_space(4.0);
                }
                match self.screen.clone() {
                    Screen::Settings => {
                        self.settings_screen(ui, ctx);
                        None
                    }
                    Screen::Recent => {
                        let Some(server_url) = self.active_server_url() else {
                            ui.label("Configure a server in Settings first.");
                            return None;
                        };
                        let action =
                            ui::recent::show(ui, &mut self.recent, &server_url, &self.file_checks);
                        toggle_watched_action = action.toggle_watched;
                        trash_action = action.trash;
                        download_action = action.download;
                        file_info_action = action.file_info;
                        action.play
                    }
                    Screen::TvShows {
                        show_id,
                        episode_id,
                        filter,
                    } => {
                        let Some(server_url) = self.active_server_url() else {
                            ui.label("Configure a server in Settings first.");
                            return None;
                        };
                        let nav = ui::tv_shows::show(
                            ui,
                            &mut self.tv_shows,
                            show_id.as_deref(),
                            episode_id.as_deref(),
                            filter.as_deref(),
                            &server_url,
                            &self.file_checks,
                        );
                        if let Some(new_screen) = nav.new_screen {
                            self.screen = new_screen;
                        }
                        toggle_watched_action = nav.toggle_watched;
                        trash_action = nav.trash;
                        download_action = nav.download;
                        file_info_action = nav.file_info;
                        watched_many_action = nav.set_watched_many;
                        trash_many_action = nav.trash_many;
                        nav.play
                    }
                    Screen::Movies { movie_id } => {
                        let Some(server_url) = self.active_server_url() else {
                            ui.label("Configure a server in Settings first.");
                            return None;
                        };
                        let action = ui::movies::show(
                            ui,
                            &mut self.movies,
                            movie_id.as_deref(),
                            &server_url,
                            &self.file_checks,
                        );
                        if let Some(new_screen) = action.new_screen {
                            self.screen = new_screen;
                        }
                        toggle_watched_action = action.toggle_watched;
                        trash_action = action.trash;
                        download_action = action.download;
                        file_info_action = action.file_info;
                        action.play
                    }
                    Screen::Library { group_id, video_id } => {
                        if let Some(server_url) = self.active_server_url() {
                            let action = ui::library::show(
                                ui,
                                &mut self.library,
                                group_id.as_deref(),
                                video_id.as_deref(),
                                &server_url,
                            );
                            if let Some(new_screen) = action.new_screen {
                                self.screen = new_screen;
                            }
                            play_video = action.play;
                            trash_action = action.trash;
                        } else {
                            ui.label("Configure a server in Settings first.");
                        }
                        None
                    }
                    Screen::Collections { collection_id, .. } => {
                        if let Some(server_url) = self.active_server_url() {
                            let action = ui::collections::show(
                                ui,
                                &mut self.collections,
                                collection_id.as_deref(),
                                &server_url,
                            );
                            if let Some(new_screen) = action.new_screen {
                                self.screen = new_screen;
                            }
                        } else {
                            ui.label("Configure a server in Settings first.");
                        }
                        None
                    }
                    Screen::Search => {
                        if self.active_server_url().is_none() {
                            ui.label("Configure a server in Settings first.");
                        } else if let Some(target) =
                            ui::search::show(ui, &mut self.search, &self.live)
                        {
                            match target {
                                ui::search::SearchTarget::Screen(screen) => self.screen = screen,
                                ui::search::SearchTarget::Guide(jump) => {
                                    self.live.jump_to = Some(jump);
                                    self.screen = Screen::Live;
                                }
                            }
                        }
                        None
                    }
                    Screen::Downloads => {
                        if let Some(server_url) = self.active_server_url() {
                            let action =
                                ui::downloads_screen::show(ui, &server_url, &self.downloads);
                            if let Some(id) = action.pause {
                                self.downloads.pause(&id);
                            }
                            if let Some((id, record)) = action.resume {
                                self.downloads.start(&id, record);
                            }
                            if let Some(id) = action.remove {
                                self.downloads.remove(&id);
                            }
                            if action.clear_finished {
                                self.downloads.clear_finished();
                            }
                            if let Some(id) = action.play {
                                download_play_action = Some(id);
                            }
                        } else {
                            ui.label("Configure a server in Settings first.");
                        }
                        None
                    }
                    Screen::Live => {
                        if let Some(server_url) = self.active_server_url() {
                            let server_id = self.settings.active_server_id.as_deref().unwrap_or("");
                            live_action = ui::live::show(
                                ui,
                                &mut self.live,
                                self.settings.show_hidden_live_channels,
                                &server_url,
                                &self.channel_genres,
                                server_id,
                            );
                        } else {
                            ui.label("Configure a server in Settings first.");
                        }
                        None
                    }
                }
            })
            .inner;

        if let Some(rec) = play_rec {
            self.start_playback(ctx, &rec);
        }
        if let Some(video) = play_video {
            self.start_playback_video(&video);
        }
        self.handle_live_action(ctx, live_action);
        if let Some((id, watched)) = toggle_watched_action {
            self.toggle_watched(ctx, &id, watched);
        }
        if let Some(id) = trash_action {
            self.trash(ctx, &id);
        }
        if let Some((ids, watched)) = watched_many_action {
            self.set_watched_many(ctx, ids, watched);
        }
        if let Some(ids) = trash_many_action {
            self.trash_many(ctx, ids);
        }
        if let Some((kind, rec)) = file_info_action {
            self.open_file_info(ctx, kind, &rec);
        }
        self.show_file_info(ctx);
        if let Some(rec) = download_action {
            if let Some(server_url) = self.active_server_url() {
                use crate::downloads::Status;
                let already = self.downloads.status(&rec.id);
                self.pending_pass_notice = Some(match already {
                    Some(Status::Done(_)) => format!("Already downloaded: {}", rec.title),
                    Some(Status::Active(_)) | Some(Status::Queued) => {
                        format!("Already downloading: {}", rec.title)
                    }
                    _ => {
                        let url = api::recordings::direct_play_url(&server_url, &rec.id);
                        let subtitle = rec.episode_title.as_ref().map(|ep| {
                            match (rec.season_number, rec.episode_number) {
                                (Some(s), Some(e)) => format!("S{s}E{e} — {ep}"),
                                _ => ep.clone(),
                            }
                        });
                        self.downloads.start(
                            &rec.id,
                            crate::downloads::DownloadRecord {
                                url,
                                title: rec.title.clone(),
                                subtitle,
                                thumbnail_url: rec
                                    .thumbnail_url
                                    .clone()
                                    .or_else(|| rec.image_url.clone()),
                            },
                        );
                        format!(
                            "Download started: {} — see the Downloads screen for progress.",
                            rec.title
                        )
                    }
                });
            }
        }
        if let Some(id) = download_play_action {
            if let Some(server_url) = self.active_server_url() {
                let tx = self.bridge.tx.clone();
                let ctx2 = ctx.clone();
                self.bridge.runtime.spawn(async move {
                    let result = api::recordings::fetch_recording_by_id(&server_url, &id).await;
                    async_bridge::send_and_repaint(&tx, &ctx2, Msg::PlayFetchedRecording(result));
                });
            }
        }

        if let (Some(now_playing), Ok(player)) = (&self.now_playing, &self.player) {
            if let Some(error) = player.take_load_error() {
                let mut message = format!("Couldn't play \"{}\": {error}.", now_playing.title);
                let file_status = self
                    .active_server_url()
                    .and_then(|server| self.file_checks.cached(&server, &now_playing.id));
                match file_status {
                    Some(crate::file_check::FileStatus::Missing) => {
                        message.push_str(" Its file isn't on the DVR's disk.")
                    }
                    Some(crate::file_check::FileStatus::Empty) => {
                        message.push_str(" The DVR's file for it is empty.")
                    }
                    _ if now_playing.too_short => {
                        message.push_str(" The DVR reports this recording as under a minute long.")
                    }
                    _ => {}
                }
                crate::logline!("{message}");
                self.error_notice = Some(message);
                self.stop_playback(ctx);
            }
        }
        // A recording that's only a second or two long (see
        // `Recording::too_short`) plays to its end at once and stops —
        // reaching the end isn't an error to mpv, so this used to leave a
        // black player with no explanation.
        if let (Some(now_playing), Ok(player)) = (&self.now_playing, &self.player) {
            let length = player.duration_secs().unwrap_or(0.0);
            if !now_playing.live
                && now_playing.in_progress.is_none()
                && length < api::types::MIN_RECORDING_SECS
                && player.eof_reached()
                && self.player_on_current_file()
            {
                let message = format!(
                    "\"{}\" ended after {length:.1} seconds: that's all the DVR saved of this \
                     recording.",
                    now_playing.title
                );
                crate::logline!("{message}");
                self.error_notice = Some(message);
                self.stop_playback(ctx);
            }
        }
        if let (Some(_), Ok(player)) = (&self.now_playing, &self.player) {
            // A jump in an in-progress recording finishing (see
            // `player::growing`): keep frames coming until it lands.
            if player.tick() {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        if self.now_playing.is_some() && self.player_on_current_file() {
            self.tick_playback_persistence(ctx);
            self.tick_captions();
            self.tick_commercial_skip();
        }

        let mut close_playback = false;
        let mut new_caption_mode = None;
        let mut new_skip_ads = None;
        let mut new_speed = None;
        let mut new_show_stats = None;
        let mut save_frame = false;
        let mut new_pip = None;
        let mut new_keep_controls = None;
        if let Some(now_playing) = &self.now_playing {
            if let Ok(player) = &self.player {
                let showing_toast = self
                    .skip_toast_until
                    .is_some_and(|until| Instant::now() < until);
                let action = ui::player_overlay::show(
                    ctx,
                    player,
                    now_playing,
                    &self.caption_tracks,
                    self.caption_mode,
                    self.skip_ads,
                    self.playback_speed,
                    showing_toast,
                    self.settings.skip_intervals,
                    &self.settings.keybindings,
                    self.settings.diagnostics_enabled,
                    self.show_stats,
                    self.player_pip,
                    self.settings.keep_player_controls_visible,
                    &mut self.player_controls_active_since,
                    &self.scrub_thumbs,
                    &self.pip_shared,
                );
                close_playback = action.close;
                new_caption_mode = action.new_caption_mode;
                new_skip_ads = action.new_skip_ads;
                new_speed = action.new_speed;
                new_show_stats = action.new_show_stats;
                save_frame = action.save_frame;
                new_pip = action.new_pip;
                new_keep_controls = action.new_keep_controls_visible;
            }
        }
        if save_frame {
            self.save_player_frame();
        }
        if let Some(show_stats) = new_show_stats {
            self.show_stats = show_stats;
        }
        if let Some(keep) = new_keep_controls {
            self.settings.keep_player_controls_visible = keep;
            if let Err(e) = self.settings.save() {
                eprintln!("settings: failed to save: {e}");
            }
        }
        if let Some(mode) = new_caption_mode {
            self.caption_mode = mode;
        }
        if let Some(skip_ads) = new_skip_ads {
            self.skip_ads = skip_ads;
        }
        if let Some(speed) = new_speed {
            self.playback_speed = speed;
            if let Ok(player) = &self.player {
                player.set_speed(speed);
            }
        }
        if let Some(pip) = new_pip {
            self.player_pip = pip;
            // Popping out of a fullscreen main window would leave the app
            // fullscreen behind the PIP window with nothing playing in it.
            if pip && ctx.input(|i| i.viewport().fullscreen).unwrap_or(false) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
            }
        }
        if close_playback {
            self.stop_playback(ctx);
        }
        // Video frames repaint whichever window shows the video; the PIP's
        // handles on the player are released when it goes away.
        let pip_up = self.player_pip && self.now_playing.is_some() && self.player.is_ok();
        if self
            .pip_active
            .swap(pip_up, std::sync::atomic::Ordering::AcqRel)
            && !pip_up
        {
            ui::player_overlay::clear_pip_shared(&self.pip_shared);
        }

        if let Err(load_error) = &self.player {
            let action = ui::mpv_needed::show(ctx, &mut self.mpv_needed, load_error);
            #[cfg(windows)]
            if action.start_download {
                let state = std::sync::Arc::new(std::sync::Mutex::new(
                    crate::mpv_install::InstallState::Starting,
                ));
                self.mpv_needed.install = Some(state.clone());
                self.bridge
                    .runtime
                    .spawn(crate::mpv_install::install(state, ctx.clone()));
            }
            if action.restart {
                match std::env::current_exe()
                    .and_then(|exe| std::process::Command::new(exe).spawn())
                {
                    Ok(_) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                    Err(e) => crate::logline!("restart failed: {e}"),
                }
            }
        }

        // Leaving Settings mid-edit must not lose the edit.
        if !matches!(self.screen, Screen::Settings) {
            let action = self.settings_ui.flush(&mut self.settings);
            self.apply_settings_action(ctx, action);
        }
    }
}

/// Human-readable name for a keybinding string such as `"Shift+ArrowLeft"`
/// or `" "` (see `player::keybindings`).
fn key_display(binding: &str) -> String {
    let (shift, name) = match binding.strip_prefix("Shift+") {
        Some(rest) => (true, rest),
        None => (false, binding),
    };
    let key = match name {
        "ArrowRight" => "→".to_string(),
        "ArrowLeft" => "←".to_string(),
        "ArrowUp" => "↑".to_string(),
        "ArrowDown" => "↓".to_string(),
        "Escape" => "Esc".to_string(),
        " " | "Space" => "Space".to_string(),
        n if n.chars().count() == 1 => n.to_uppercase(),
        n => n.to_string(),
    };
    if shift {
        format!("Shift + {key}")
    } else {
        key
    }
}

/// Key/description rows for the shortcuts overlay: a two-column grid when
/// there's room, otherwise each row's chips above its (wrapping) description.
fn shortcut_rows(ui: &mut egui::Ui, salt: usize, rows: &[(String, Vec<String>)], stacked: bool) {
    let p = theme::palette();
    if stacked {
        ui.spacing_mut().item_spacing.y = 4.0;
        for (desc, keys) in rows {
            key_chips(ui, keys);
            ui.add(egui::Label::new(egui::RichText::new(desc).color(p.fg_dim)).wrap());
            ui.add_space(4.0);
        }
    } else {
        egui::Grid::new(("shortcuts_grid", salt))
            .num_columns(2)
            .spacing(egui::vec2(24.0, 8.0))
            .show(ui, |ui| {
                for (desc, keys) in rows {
                    key_chips(ui, keys);
                    ui.add(egui::Label::new(egui::RichText::new(desc).color(p.fg_dim)).wrap());
                    ui.end_row();
                }
            });
    }
}

/// A wrapping row of key chips (already display strings): sunken fill, small
/// radius, monospace.
fn key_chips(ui: &mut egui::Ui, keys: &[String]) {
    let p = theme::palette();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for key in keys {
            egui::Frame::none()
                .fill(p.sunken)
                .stroke(egui::Stroke::new(1.0_f32, p.border))
                .rounding(theme::small_radius())
                .inner_margin(egui::Margin::symmetric(6.0, 2.0))
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(key).monospace().color(p.fg));
                });
        }
    });
}

/// Shared by every screen's optimistic-watched-toggle rollback and success
/// path — patches whichever cached list actually contains this recording,
/// no-op if it doesn't (e.g. a screen that hasn't fetched this item at all).
fn patch_watched(items: &mut ui::Loaded<Vec<api::types::Recording>>, id: &str, watched: bool) {
    if let ui::Loaded::Ready(list) = items {
        if let Some(rec) = list.iter_mut().find(|r| r.id == id) {
            rec.watched = watched;
        }
    }
}

/// Patches playback_time (and watched, if marked) after a successful save —
/// same "keep the local cache in sync with what was actually persisted"
/// principle as `patch_watched`.
fn patch_playback(
    items: &mut ui::Loaded<Vec<api::types::Recording>>,
    id: &str,
    position: f64,
    watched: bool,
) {
    if let ui::Loaded::Ready(list) = items {
        if let Some(rec) = list.iter_mut().find(|r| r.id == id) {
            rec.playback_time = position;
            if watched {
                rec.watched = true;
            }
        }
    }
}

/// `patch_playback` for the Videos screen's cached list.
fn patch_video_playback(
    items: &mut ui::Loaded<Vec<api::types::Video>>,
    id: &str,
    position: f64,
    watched: bool,
) {
    if let ui::Loaded::Ready(list) = items {
        if let Some(video) = list.iter_mut().find(|v| v.id == id) {
            video.playback_time = position;
            if watched {
                video.watched = true;
            }
        }
    }
}

fn remove_recording(items: &mut ui::Loaded<Vec<api::types::Recording>>, id: &str) {
    if let ui::Loaded::Ready(list) = items {
        list.retain(|r| r.id != id);
    }
}

fn find_recording<'a>(
    items: &'a ui::Loaded<Vec<api::types::Recording>>,
    id: &str,
) -> Option<&'a api::types::Recording> {
    match items {
        ui::Loaded::Ready(list) => list.iter().find(|r| r.id == id),
        _ => None,
    }
}

/// Decrements a show's episode-count/unwatched badge after one of its
/// episodes is trashed, removing the show entirely once its count reaches
/// zero (it no longer exists as a show server-side at that point). Returns
/// `true` if the show was removed.
/// "Title S1E4 Episode" for messages, falling back to the bare id when the
/// recording isn't in the loaded episodes.
fn recording_title(list: &ui::Loaded<Vec<api::types::Recording>>, id: &str) -> String {
    match find_recording(list, id) {
        Some(r) => match (&r.episode_title, r.season_number, r.episode_number) {
            (Some(ep), Some(s), Some(e)) => format!("\"{} S{s}E{e} {ep}\"", r.title),
            (Some(ep), _, _) => format!("\"{} {ep}\"", r.title),
            _ => format!("\"{}\"", r.title),
        },
        None => format!("recording {id}"),
    }
}

fn patch_show_episode_removed(
    shows: &mut ui::Loaded<Vec<api::types::Show>>,
    show_id: &str,
    was_watched: bool,
) -> bool {
    let ui::Loaded::Ready(list) = shows else {
        return false;
    };
    let Some(s) = list.iter_mut().find(|s| s.id == show_id) else {
        return false;
    };
    s.episode_count = s.episode_count.saturating_sub(1);
    if !was_watched {
        s.number_unwatched = s.number_unwatched.saturating_sub(1);
    }
    if s.episode_count == 0 {
        list.retain(|s| s.id != show_id);
        true
    } else {
        false
    }
}

/// The Details / Debug Log dialog's state — see `App::show_file_info`.
struct FileInfoDialog {
    /// The recording it's for, so a late response for another one is dropped.
    id: String,
    kind: ui::recording_detail::FileInfo,
    title: String,
    /// `None` while loading.
    body: Option<Result<ui::file_details::FileInfoBody, String>>,
}

/// mpv's new-frame callback (see `Player::new`). mpv calls it from its own
/// threads — including ones its core blocks on — so it must never wait on
/// egui's context lock, which `request_repaint_of` takes and which the UI
/// thread holds during `ctx.input` and friends. Waiting there deadlocked
/// playback start: the UI thread under that lock asked mpv for a property,
/// mpv's core waited on its video thread, and that thread sat in this
/// callback waiting for the lock. So the callback only flags a helper
/// thread, which does the waiting instead. The thread ends when the player
/// (and with it this closure's sender) is dropped.
fn repaint_notifier(
    ctx: egui::Context,
    pip_active: Arc<std::sync::atomic::AtomicBool>,
) -> Box<dyn Fn() + Send + Sync> {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;

    let (tx, rx) = mpsc::channel::<()>();
    let pending = Arc::new(AtomicBool::new(false));
    let thread_pending = pending.clone();
    std::thread::Builder::new()
        .name("mpv-repaint".into())
        .spawn(move || {
            while rx.recv().is_ok() {
                thread_pending.store(false, Ordering::Release);
                // egui turns a zero-delay request into two passes ("to give
                // things time to settle"); a 1 us delay is the same wakeup
                // without the extra pass.
                // The video is drawn by whichever window shows it. Targeted
                // explicitly: this runs on a helper thread, where "the
                // current viewport" means nothing. The popped-out window is
                // a deferred viewport, so these repaint it alone.
                let target = if pip_active.load(Ordering::Acquire) {
                    ui::player_overlay::pip_viewport_id()
                } else {
                    egui::ViewportId::ROOT
                };
                ctx.request_repaint_after_for(std::time::Duration::from_micros(1), target);
            }
        })
        .expect("failed to spawn the mpv repaint thread");
    Box::new(move || {
        // Coalesced: one wakeup in flight is enough for any number of
        // frames that arrive before it's handled.
        if !pending.swap(true, Ordering::AcqRel) {
            let _ = tx.send(());
        }
    })
}

/// Dev diagnostic: with `DVRDESK_FRAME_LOG=1`, logs frames per second and
/// the `request_repaint` call sites that caused them, once a second.
pub(crate) fn frame_log(ctx: &egui::Context, label: &str) {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static ON: OnceLock<bool> = OnceLock::new();
    static STATE: Mutex<Option<HashMap<String, (std::time::Instant, u32)>>> = Mutex::new(None);
    if !*ON.get_or_init(|| std::env::var_os("DVRDESK_FRAME_LOG").is_some_and(|v| v != "0")) {
        return;
    }
    let mut g = STATE.lock().unwrap();
    let (since, frames) = g
        .get_or_insert_with(HashMap::new)
        .entry(label.to_string())
        .or_insert_with(|| (std::time::Instant::now(), 0));
    *frames += 1;
    if since.elapsed() >= std::time::Duration::from_secs(1) {
        let causes: Vec<String> = ctx.repaint_causes().iter().map(|c| c.to_string()).collect();
        let line = format!("{label} frames/s: {frames}; repaint causes: {causes:?}");
        crate::log::write_line(&line);
        eprintln!("{line}");
        *since = std::time::Instant::now();
        *frames = 0;
    }
}
