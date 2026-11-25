//! Settings: a category list beside one short form, one pane at a time in
//! narrow windows. Changes apply as each edit is finished (see `drafts`),
//! and everything is reachable from the keyboard (see `form`).
//!
//! Deliberately not ported from the old app yet: bug report composer,
//! persistent client error log, GitHub compatibility-matrix check. Also
//! dropped as obsolete: Storage Share Path / SRT sidecar subtitles (captions
//! come from the recording's own track, see `player/captions.rs`) and
//! "Prefer remux stream".

mod drafts;
mod form;
mod guide;
mod pages;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use egui::{Context, Event, Key, Modifiers, RichText, Sense, Ui};

use self::drafts::{Block, Outcome, Problem};
use self::form::{Cmd, Confirm, Form};
use super::kit::{self, icon};
use super::layout::{self, PaneState, WidthClass};
use super::nav::{self, ListKey};
use crate::deploy::Deploys;
use crate::state::settings::{AppSettings, DeployTarget, ServerOption};
use crate::theme::{self, palette};

/// How long "Saved" stays in the header.
const SAVED_SECS: f64 = 2.0;
const FORM_MAX_W: f32 = 720.0;
const FORM_PAGE_ROWS: usize = 8;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
enum Category {
    #[default]
    Servers,
    Playback,
    Captions,
    LiveTv,
    History,
    Storage,
    Appearance,
    About,
}

impl Category {
    const ALL: [Category; 8] = [
        Category::Servers,
        Category::Playback,
        Category::Captions,
        Category::LiveTv,
        Category::History,
        Category::Storage,
        Category::Appearance,
        Category::About,
    ];

    fn title(self) -> &'static str {
        match self {
            Category::Servers => "Servers",
            Category::Playback => "Playback",
            Category::Captions => "Captions",
            Category::LiveTv => "Live TV",
            Category::History => "Guide history",
            Category::Storage => "Storage",
            Category::Appearance => "Appearance",
            Category::About => "About",
        }
    }

    fn summary(self) -> &'static str {
        match self {
            Category::Servers => "Channels DVR servers. One is active at a time.",
            Category::Playback => "Keys, skip lengths and diagnostics for the player.",
            Category::Captions => "How closed captions look.",
            Category::LiveTv => "The program guide.",
            Category::History => {
                "Keeps past guide data so the Live guide can show earlier programs. Optional."
            }
            Category::Storage => "Where DVRDesk keeps its files.",
            Category::Appearance => "Theme and window.",
            Category::About => "",
        }
    }

    fn of(block: &Block) -> Category {
        match block {
            Block::Server(_) => Category::Servers,
            Block::Key(_) => Category::Playback,
            Block::History | Block::Target(_) => Category::History,
            Block::Dir(_) => Category::Storage,
        }
    }
}

pub struct SettingsState {
    // Drafts (see `drafts`).
    servers: Vec<ServerOption>,
    keys: [String; 6],
    history_url: String,
    dirs: [String; 3],
    targets: Vec<DeployTarget>,
    /// Drafts changed by the user and not yet applied.
    dirty: HashSet<Block>,
    /// Why a changed draft couldn't be applied.
    problems: HashMap<Block, Problem>,
    /// Settings changed in memory but not yet written to disk.
    persist_pending: bool,
    save_error: Option<String>,
    just_saved: bool,
    saved_at: Option<f64>,
    /// Folders as they were at launch, which is when they're read.
    startup_dirs: [String; 3],

    /// Keyed by server id. Present with `true`/`false` once a probe
    /// completes; absent before the first probe.
    probe_results: HashMap<String, bool>,
    probe_in_flight: HashSet<String>,
    history_probe_in_flight: bool,
    history_probe_result: Option<Result<(), String>>,
    /// Set by "Install on this PC"; once that install reports Running, the
    /// guide history URL is pointed at it and this is cleared.
    this_pc_install_pending: bool,
    this_pc_removed_seen: bool,

    migration_draft: String,
    migration_result: Option<Result<String, String>>,
    /// Computed once when this screen is created. `None` means no old-app
    /// installation was found (or this platform doesn't support direct
    /// detection).
    detected_legacy_path: Option<PathBuf>,
    /// Kept apart from `migration_result` (the paste path) so the two don't
    /// overwrite each other's message.
    legacy_import_result: Option<Result<String, String>>,

    // Where the user is.
    category: Category,
    category_moved: bool,
    pane: PaneState,
    cursor: usize,
    /// Stops drawn on the current page last frame.
    stops: usize,
    cursor_block: Option<Block>,
    /// A widget had focus at the end of last frame.
    was_focused: bool,
    focus_new: Option<Block>,
    confirm: Option<(Confirm, f64)>,
    /// Started with no server set up.
    first_run: bool,
    show_import: Option<bool>,
    show_targets: bool,
    advanced: HashSet<String>,
}

impl SettingsState {
    pub fn new(settings: &AppSettings) -> Self {
        let mut state = Self {
            servers: settings.servers.clone(),
            keys: drafts::key_texts(&settings.keybindings),
            history_url: settings.history_service_url.clone().unwrap_or_default(),
            dirs: drafts::dir_texts(settings),
            targets: settings.guide_deploy_targets.clone(),
            dirty: HashSet::new(),
            problems: HashMap::new(),
            persist_pending: false,
            save_error: None,
            just_saved: false,
            saved_at: None,
            startup_dirs: drafts::dir_texts(settings),

            probe_results: HashMap::new(),
            probe_in_flight: HashSet::new(),
            history_probe_in_flight: false,
            history_probe_result: None,
            this_pc_install_pending: false,
            this_pc_removed_seen: false,

            migration_draft: String::new(),
            migration_result: None,
            detected_legacy_path: crate::migration::detect_legacy_install(),
            legacy_import_result: None,

            category: Category::default(),
            category_moved: false,
            pane: PaneState::default(),
            cursor: 0,
            stops: 0,
            cursor_block: None,
            was_focused: false,
            focus_new: None,
            confirm: None,
            first_run: settings.servers.is_empty(),
            show_import: None,
            show_targets: false,
            advanced: HashSet::new(),
        };
        if state.first_run {
            // Open on an empty server, ready to be typed into.
            let id = new_server_id();
            state.focus_new = Some(Block::Server(id.clone()));
            state.servers.push(ServerOption {
                id,
                name: String::new(),
                url: String::new(),
                tailscale_url: None,
            });
            state.pane.open();
        }
        state
    }

    /// Called once a probe spawned via `SettingsAction::probe_server`
    /// completes.
    pub fn probe_completed(&mut self, server_id: &str, reachable: bool) {
        self.probe_in_flight.remove(server_id);
        self.probe_results.insert(server_id.to_string(), reachable);
    }

    /// Keeps the URL field in step when the URL is set outside this screen
    /// (auto-discovery of a service on the DVR's host).
    pub fn history_url_changed(&mut self, url: &str) {
        self.history_url = url.to_string();
        self.dirty.remove(&Block::History);
        self.problems.remove(&Block::History);
    }

    pub fn history_probe_completed(&mut self, result: Result<(), String>) {
        self.history_probe_in_flight = false;
        self.history_probe_result = Some(result);
    }

    /// The caller's report on writing the settings file.
    pub fn save_finished(&mut self, result: Result<(), String>) {
        self.just_saved = result.is_ok();
        self.save_error = result.err();
    }

    /// Applies whatever is still pending. Call when the screen isn't showing
    /// and when the app quits, so leaving never loses a valid edit.
    pub fn flush(&mut self, settings: &mut AppSettings) -> SettingsAction {
        let mut action = SettingsAction::default();
        let outcome = self.settle(settings, None);
        merge(&mut action, outcome);
        action.settings_changed = std::mem::take(&mut self.persist_pending);
        self.was_focused = false;
        self.confirm = None;
        action
    }
}

#[derive(Default)]
pub struct SettingsAction {
    /// `(server_id, url)` — caller spawns the async reachability probe;
    /// the result comes back to `SettingsState::probe_completed`.
    pub probe_server: Option<(String, String)>,
    /// `settings` was changed in place and should be written to disk.
    pub settings_changed: bool,
    /// The active server isn't set here: switching also resets every
    /// screen's cached data and stops playback, which only `App` can do.
    pub switch_server: Option<String>,
    /// URL to probe for the optional history service.
    pub probe_history_service: Option<String>,

    /// `(id, target)` for each deploy action this frame — `App` forwards
    /// these straight into the matching `Deploys` method, which owns the
    /// async work.
    pub test_deploy_target: Option<(String, DeployTarget)>,
    pub run_deploy_target: Option<(String, DeployTarget)>,
    pub check_deploy_status: Option<(String, DeployTarget)>,
    pub remove_deploy_target: Option<(String, DeployTarget)>,
    /// Needs `App`'s own `channel_genres`.
    pub reset_channel_genres: bool,
}

fn merge(action: &mut SettingsAction, outcome: Outcome) {
    if let Some(probe) = outcome.probe_server {
        action.probe_server.get_or_insert(probe);
    }
    if let Some(url) = outcome.probe_history {
        action.probe_history_service.get_or_insert(url);
    }
    if let Some(id) = outcome.activate {
        action.switch_server.get_or_insert(id);
    }
}

/// What a page draws with.
struct Page<'a> {
    state: &'a mut SettingsState,
    settings: &'a mut AppSettings,
    deploys: &'a Deploys,
    action: &'a mut SettingsAction,
}

fn new_id(prefix: &str) -> String {
    format!(
        "{prefix}_{}",
        chrono::Local::now()
            .timestamp_nanos_opt()
            .unwrap_or_default()
    )
}

fn new_server_id() -> String {
    new_id("srv")
}

fn new_deploy_id() -> String {
    new_id("dep")
}

/// Space and the single-letter commands, which `nav` doesn't know about.
fn take_command(ctx: &Context) -> Option<(Option<Cmd>, bool)> {
    if !nav::keys_enabled(ctx) {
        return None;
    }
    ctx.input_mut(|i| {
        if i.modifiers.ctrl || i.modifiers.alt || i.modifiers.command {
            return None;
        }
        let classify = |e: &Event| {
            let Event::Text(t) = e else { return None };
            Some(match t.as_str() {
                " " => (None, true),
                "a" => (Some(Cmd::Add), false),
                "t" => (Some(Cmd::Test), false),
                "u" => (Some(Cmd::Use), false),
                "r" => (Some(Cmd::Reset), false),
                _ => return None,
            })
        };
        let at = i.events.iter().position(|e| classify(e).is_some())?;
        classify(&i.events.remove(at))
    })
}

/// Reads the keys for whichever pane is active. Returns what the form should
/// do with its cursor.
fn read_keys(ctx: &Context, state: &mut SettingsState) -> Form {
    // Esc already made egui drop focus this frame; it ends the edit and
    // nothing more.
    if state.was_focused && ctx.memory(|m| m.focused().is_none()) {
        ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    }
    let now = ctx.input(|i| i.time);
    if state
        .confirm
        .as_ref()
        .is_some_and(|(_, until)| now >= *until)
    {
        state.confirm = None;
    }

    let mut form = Form::default();
    let mut key = nav::list_keys(ctx);
    if key == Some(ListKey::Back) && state.confirm.take().is_some() {
        key = None;
    }

    if state.pane.detail_active {
        let command = take_command(ctx);
        if let Some((cmd, activate)) = command {
            form.cmd = cmd;
            form.activate = activate;
        }
        match key {
            Some(ListKey::Back) => state.pane.back(),
            Some(ListKey::Open) => form.activate = true,
            Some(ListKey::Delete) => form.cmd = Some(Cmd::Delete),
            Some(k) => {
                let mut cursor = Some(state.cursor);
                form.scroll = nav::apply_move(&mut cursor, state.stops, k, FORM_PAGE_ROWS);
                state.cursor = cursor.unwrap_or(0);
            }
            None => {}
        }
    } else if let Some(k) = key {
        let current = Category::ALL.iter().position(|&c| c == state.category);
        match k {
            ListKey::Open => {
                state.pane.open();
                state.cursor = 0;
                form.scroll = true;
            }
            _ => {
                let mut cursor = current;
                if nav::apply_move(&mut cursor, Category::ALL.len(), k, Category::ALL.len()) {
                    state.category = Category::ALL[cursor.unwrap_or(0)];
                    state.category_moved = true;
                    state.cursor = 0;
                    state.cursor_block = None;
                }
            }
        }
    }
    form
}

pub fn show(
    ui: &mut Ui,
    state: &mut SettingsState,
    settings: &mut AppSettings,
    deploys: &Deploys,
) -> SettingsAction {
    let mut action = SettingsAction::default();
    let ctx = ui.ctx().clone();

    let mut form = read_keys(&ctx, state);
    header(ui, state);
    form.cursor = state.cursor;
    form.active = state.pane.detail_active;
    form.confirm = state.confirm.take();
    form.last_block = state.cursor_block.clone();

    {
        let mut page = Page {
            state: &mut *state,
            settings: &mut *settings,
            deploys,
            action: &mut action,
        };
        guide::sync_this_pc(&mut page);

        let compact = layout::width_class(&ctx) == WidthClass::Compact;
        let nav_width = match layout::width_class(&ctx) {
            WidthClass::Wide => 200.0,
            _ => 168.0,
        };
        let before = page.state.pane;
        let mut pane = before;
        let title = page.state.category.title();
        layout::two_pane_nav(
            ui,
            "settings_panes",
            &mut pane,
            nav_width,
            title,
            &mut (&mut page, &mut form),
            |ui, active, (page, form)| categories(ui, active, page, form, compact),
            |ui, (page, form)| detail(ui, page, form, compact),
        );
        // Choosing a category or going back changes the pane from inside.
        if pane != before {
            page.state.pane = pane;
        }
    }

    if form.engaged {
        state.pane.open();
    }
    if form.count > 0 && form.cursor >= form.count {
        form.cursor = form.count - 1;
        ctx.request_repaint();
    }
    state.cursor = form.cursor;
    state.stops = form.count;
    state.cursor_block = form.cursor_block.take();
    state.confirm = form.confirm.take();
    if state.confirm.is_some() {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(form::CONFIRM_SECS));
    }
    state.was_focused = ctx.memory(|m| m.focused().is_some());

    let outcome = state.settle(settings, form.held.as_ref());
    if outcome.probe_server.is_some() || outcome.probe_history.is_some() {
        ctx.request_repaint();
    }
    merge(&mut action, outcome);

    // One write when a drag ends, not one per frame of it.
    if state.persist_pending && !ctx.input(|i| i.pointer.any_down()) {
        state.persist_pending = false;
        action.settings_changed = true;
    }
    action
}

/// The page title, with whether everything is saved on the right.
fn header(ui: &mut Ui, state: &mut SettingsState) {
    let p = palette();
    let now = ui.input(|i| i.time);
    if std::mem::take(&mut state.just_saved) {
        state.saved_at = Some(now);
    }
    let saved_for = state
        .saved_at
        .map(|t| now - t)
        .filter(|age| *age < SAVED_SECS);
    let unsaved = state.problems.len();
    let mut jump = false;
    kit::page_header(ui, "Settings", |ui| {
        if let Some(e) = &state.save_error {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{} Couldn't save: {e}", icon::ERROR)).color(p.danger),
                )
                .truncate(),
            )
            .on_hover_text(e);
        } else if unsaved > 0 {
            let plural = if unsaved == 1 { "change" } else { "changes" };
            let text = format!("{} {unsaved} {plural} not saved", icon::WARNING);
            let button = egui::Button::new(RichText::new(text).color(p.fg)).frame(false);
            jump = ui.add(button).on_hover_text("Show it").clicked();
        } else if let Some(age) = saved_for {
            ui.label(RichText::new(format!("{} Saved", icon::CHECK)).color(p.fg_dim));
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs_f64(SAVED_SECS - age));
        }
    });
    if jump {
        if let Some(category) = Category::ALL
            .into_iter()
            .find(|c| state.problems.keys().any(|b| Category::of(b) == *c))
        {
            state.category = category;
            state.pane.open();
            state.cursor = 0;
        }
    }
}

fn categories(ui: &mut Ui, active: bool, page: &mut Page, form: &mut Form, compact: bool) {
    let p = palette();
    // Follow the keyboard only when it moves, so the wheel can still scroll.
    let moved = std::mem::take(&mut page.state.category_moved);
    egui::ScrollArea::vertical()
        .id_salt("settings_categories")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for category in Category::ALL {
                let broken = page
                    .state
                    .problems
                    .keys()
                    .any(|b| Category::of(b) == category);
                let trailing = if broken {
                    Some(("!".to_string(), p.danger))
                } else {
                    match category {
                        Category::Servers => {
                            Some((page.settings.servers.len().to_string(), p.fg_dim))
                        }
                        Category::History => {
                            let on = page.settings.history_service_url.is_some();
                            Some((if on { "On" } else { "Off" }.to_string(), p.fg_dim))
                        }
                        _ => None,
                    }
                };
                let selected = page.state.category == category;
                let resp = kit::select_row_status(
                    ui,
                    selected,
                    active,
                    category.title(),
                    trailing.as_ref().map(|(t, c)| (t.as_str(), *c)),
                );
                nav::scroll_if_moved(&resp, selected && moved);
                if resp.clicked() {
                    page.state.category = category;
                    form.cursor = 0;
                    page.state.cursor_block = None;
                    // `show` reads the pane back from the layout, so record
                    // the choice for after it returns.
                    if compact {
                        page.state.pane.open();
                    } else {
                        page.state.pane.back();
                    }
                    ui.ctx().request_repaint();
                }
            }
        });
}

fn detail(ui: &mut Ui, page: &mut Page, form: &mut Form, compact: bool) {
    let category = page.state.category;
    egui::ScrollArea::vertical()
        .id_salt(("settings_form", category))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let margin = if compact { 0.0 } else { 10.0 };
            egui::Frame::none()
                .inner_margin(egui::Margin::symmetric(margin, 8.0))
                .show(ui, |ui| {
                    let width = ui.available_width().min(FORM_MAX_W);
                    ui.set_max_width(width);
                    form.fit(width);
                    ui.spacing_mut().item_spacing.y = 4.0;
                    // Compact windows already name the page beside "Back".
                    if !compact {
                        form::indent(ui, |ui| {
                            ui.label(RichText::new(category.title()).font(theme::bold(16.0)));
                        });
                    }
                    if !category.summary().is_empty() {
                        form::help(ui, category.summary());
                    }
                    ui.add_space(10.0);
                    match category {
                        Category::Servers => pages::servers(page, ui, form),
                        Category::Playback => pages::playback(page, ui, form),
                        Category::Captions => pages::captions(page, ui, form),
                        Category::LiveTv => pages::live_tv(page, ui, form),
                        Category::History => guide::show(page, ui, form),
                        Category::Storage => pages::storage(page, ui, form),
                        Category::Appearance => pages::appearance(page, ui, form),
                        Category::About => pages::about(ui, form),
                    }
                    // Room to scroll the last row clear of the edge.
                    ui.allocate_exact_size(egui::vec2(1.0, 12.0), Sense::hover());
                });
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::settings::DeployKind;

    struct Harness {
        ctx: Context,
        state: SettingsState,
        settings: AppSettings,
        deploys: Deploys,
        _runtime: tokio::runtime::Runtime,
        time: f64,
        size: egui::Vec2,
    }

    impl Harness {
        fn new(settings: AppSettings) -> Self {
            let ctx = Context::default();
            theme::install(&ctx, egui::ThemePreference::Dark);
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let deploys = Deploys::new(runtime.handle().clone(), ctx.clone());
            Self {
                state: SettingsState::new(&settings),
                ctx,
                settings,
                deploys,
                _runtime: runtime,
                time: 0.0,
                size: egui::vec2(1300.0, 900.0),
            }
        }

        /// One frame; returns the action and the widest point painted into.
        fn frame(&mut self, events: Vec<Event>) -> SettingsAction {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.size)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut action = SettingsAction::default();
            let ctx = self.ctx.clone();
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    action = show(ui, &mut self.state, &mut self.settings, &self.deploys);
                    assert!(
                        ui.min_rect().right() <= self.size.x + 0.5,
                        "{:?} overflows {} at {}",
                        self.state.category,
                        ui.min_rect().right(),
                        self.size.x
                    );
                });
            });
            action
        }

        fn text(&mut self, t: &str) -> SettingsAction {
            self.frame(vec![Event::Text(t.into())])
        }

        fn key(&mut self, key: Key) -> SettingsAction {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }])
        }
    }

    fn full_settings() -> AppSettings {
        let mut s = AppSettings::default();
        for (id, name) in [("a", "Home"), ("b", "A cabin with a rather long name")] {
            s.servers.push(ServerOption {
                id: id.into(),
                name: name.into(),
                url: "http://192.168.1.4:8089".into(),
                tailscale_url: None,
            });
        }
        s.active_server_id = Some("a".into());
        let mut t = DeployTarget::new_local("t".into(), "http://192.168.1.4:8089".into());
        t.kind = DeployKind::Remote;
        s.guide_deploy_targets.push(t);
        s
    }

    #[test]
    fn every_page_fits_every_width() {
        for settings in [AppSettings::default(), full_settings()] {
            for size in [
                (360.0, 320.0),
                (700.0, 500.0),
                (1000.0, 700.0),
                (1600.0, 1000.0),
            ] {
                let mut h = Harness::new(settings.clone());
                h.size = size.into();
                h.state.show_targets = true;
                h.state.show_import = Some(true);
                h.state.advanced.insert("t".into());
                for category in Category::ALL {
                    h.state.category = category;
                    for open in [false, true] {
                        h.state.pane.detail_active = open;
                        for _ in 0..3 {
                            h.frame(vec![]);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn keyboard_walks_categories_and_form() {
        let mut h = Harness::new(full_settings());
        h.frame(vec![]);
        h.text("j");
        assert_eq!(h.state.category, Category::Playback);
        h.text("k");
        h.key(Key::Enter);
        assert!(h.state.pane.detail_active);
        h.frame(vec![]);
        assert!(h.state.stops > 4);
        h.text("j");
        assert_eq!(h.state.cursor, 1);
        h.key(Key::Escape);
        assert!(!h.state.pane.detail_active);
    }

    #[test]
    fn typing_applies_once_escape_ends_the_edit() {
        let mut h = Harness::new(full_settings());
        h.frame(vec![]);
        h.key(Key::Enter);
        h.frame(vec![]);
        // First stop is the first server's name.
        h.key(Key::Enter);
        h.frame(vec![]);
        h.text("j");
        assert!(
            h.state.servers[0].name.contains('j'),
            "typed into the field"
        );
        assert_eq!(
            h.settings.servers[0].name, "Home",
            "not applied while editing"
        );
        let action = h.key(Key::Escape);
        assert!(action.settings_changed);
        assert!(h.settings.servers[0].name.contains('j'));
        assert!(h.state.pane.detail_active, "Esc only ended the edit");
        h.frame(vec![]);
        h.key(Key::Escape);
        assert!(!h.state.pane.detail_active);
    }

    #[test]
    fn delete_asks_twice() {
        let mut h = Harness::new(full_settings());
        h.frame(vec![]);
        h.key(Key::Enter);
        h.frame(vec![]);
        h.text("d");
        assert_eq!(h.settings.servers.len(), 2);
        h.frame(vec![]);
        let action = h.text("d");
        assert_eq!(h.settings.servers.len(), 1);
        assert_eq!(action.switch_server.as_deref(), Some("b"));
    }

    #[test]
    fn first_run_focuses_a_new_server() {
        let mut h = Harness::new(AppSettings::default());
        h.frame(vec![]);
        h.frame(vec![]);
        h.text("Den");
        assert_eq!(h.state.servers[0].name, "Den");
        assert!(h.settings.servers.is_empty());
    }

    #[test]
    fn leaving_the_screen_applies_pending_edits() {
        let mut h = Harness::new(full_settings());
        h.state.keys[1] = "x".into();
        h.state.edited(Block::Key(1));
        let action = h.state.flush(&mut h.settings);
        assert!(action.settings_changed);
        assert_eq!(h.settings.keybindings.skip_forward, ["x"]);
    }
}
