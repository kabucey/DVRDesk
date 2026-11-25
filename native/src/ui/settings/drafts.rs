//! The text drafts behind the Settings fields, and when they become settings.
//!
//! There are no Save buttons. Toggles, sliders and numbers write straight to
//! `AppSettings`. Anything typed stays a draft until focus leaves its
//! [`Block`]; [`SettingsState::settle`] then applies it if it is valid. An
//! invalid draft is never applied and never thrown away: it stays in its
//! field with the reason beside it.

use crate::state::settings::{
    AppSettings, DeployKind, DeployTarget, KeybindingsConfig, ServerOption, SkipIntervalsConfig,
};

use super::SettingsState;

/// The unit that is validated and applied together.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Block {
    Server(String),
    Target(String),
    /// Index into [`KEY_ACTIONS`].
    Key(usize),
    History,
    /// Index into [`DIR_LABELS`].
    Dir(usize),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Problem {
    Text(String),
    /// Offered as a button rather than created on the way: a half-typed path
    /// must not leave folders behind.
    MissingFolder,
}

/// The player actions in the order they are listed.
pub(super) const KEY_ACTIONS: [&str; 6] = [
    "Play or pause",
    "Skip forward",
    "Skip back",
    "Fast forward",
    "Fast reverse",
    "Close player",
];

pub(super) const DIR_DOWNLOADS: usize = 0;
pub(super) const DIR_BUFFER: usize = 1;
pub(super) const DIR_LABELS: [&str; 3] = [
    "Downloads folder",
    "Live buffer folder",
    "Cache and log folder",
];

pub(super) fn bindings(kb: &KeybindingsConfig, i: usize) -> &Vec<String> {
    match i {
        0 => &kb.play_pause,
        1 => &kb.skip_forward,
        2 => &kb.skip_back,
        3 => &kb.fast_forward,
        4 => &kb.fast_reverse,
        _ => &kb.close,
    }
}

fn bindings_mut(kb: &mut KeybindingsConfig, i: usize) -> &mut Vec<String> {
    match i {
        0 => &mut kb.play_pause,
        1 => &mut kb.skip_forward,
        2 => &mut kb.skip_back,
        3 => &mut kb.fast_forward,
        4 => &mut kb.fast_reverse,
        _ => &mut kb.close,
    }
}

/// The skip length belonging to action `i`, for the actions that have one.
pub(super) fn skip_mut(skip: &mut SkipIntervalsConfig, i: usize) -> Option<&mut u32> {
    match i {
        1 => Some(&mut skip.skip_forward),
        2 => Some(&mut skip.skip_back),
        3 => Some(&mut skip.fast_forward),
        4 => Some(&mut skip.fast_reverse),
        _ => None,
    }
}

/// A binding list as field text. The space bar is stored as `" "`, which a
/// comma-separated field can't hold (it trims away), so it is spelled out.
pub(super) fn key_text(keys: &[String]) -> String {
    keys.iter()
        .map(|k| match k.as_str() {
            " " => "Space",
            "Shift+ " => "Shift+Space",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn split_keys(text: &str) -> Vec<String> {
    text.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

pub(super) fn key_texts(kb: &KeybindingsConfig) -> [String; 6] {
    std::array::from_fn(|i| key_text(bindings(kb, i)))
}

pub(super) fn dir_texts(s: &AppSettings) -> [String; 3] {
    [
        s.download_dir.clone(),
        s.buffer_dir.clone(),
        s.cache_dir.clone(),
    ]
}

fn dir_mut(s: &mut AppSettings, i: usize) -> &mut String {
    match i {
        DIR_DOWNLOADS => &mut s.download_dir,
        DIR_BUFFER => &mut s.buffer_dir,
        _ => &mut s.cache_dir,
    }
}

pub(super) fn dir_path(s: &AppSettings, i: usize) -> std::path::PathBuf {
    match i {
        DIR_DOWNLOADS => s.download_path(),
        DIR_BUFFER => s.buffer_path(),
        _ => s.cache_path(),
    }
}

pub(super) fn normalize_server_url(raw: &str) -> String {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return url;
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        url = format!("http://{url}");
    }
    while url.len() > 1 && url.ends_with('/') {
        url.pop();
    }
    url
}

/// Matches the old app's validation: scheme + host + explicit `:port`.
fn is_valid_server_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"));
    let Some(rest) = rest else { return false };
    match rest.rsplit_once(':') {
        Some((host, port)) => {
            !host.is_empty() && !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())
        }
        None => false,
    }
}

pub(super) fn is_blank_server(s: &ServerOption) -> bool {
    s.name.trim().is_empty()
        && s.url.trim().is_empty()
        && s.tailscale_url
            .as_deref()
            .is_none_or(|t| t.trim().is_empty())
}

fn validate_server(s: &ServerOption) -> Result<ServerOption, String> {
    let name = s.name.trim().to_string();
    let url = normalize_server_url(&s.url);
    if name.is_empty() {
        return Err("Add a name.".into());
    }
    if url.is_empty() {
        return Err("Add a URL.".into());
    }
    if !is_valid_server_url(&url) {
        return Err("Add a port, like http://192.168.1.4:8089.".into());
    }
    let tailscale_url = s
        .tailscale_url
        .as_deref()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(normalize_server_url);
    if tailscale_url
        .as_deref()
        .is_some_and(|t| !is_valid_server_url(t))
    {
        return Err("The Tailscale URL needs a port, like :8089.".into());
    }
    Ok(ServerOption {
        id: s.id.clone(),
        name,
        url,
        tailscale_url,
    })
}

fn validate_target(t: &DeployTarget) -> Result<(), String> {
    if t.name.trim().is_empty() {
        return Err("Add a name.".into());
    }
    if t.kind == DeployKind::Remote
        && (t.ssh_host.trim().is_empty() || t.ssh_user.trim().is_empty())
    {
        return Err("Add an SSH host and user.".into());
    }
    Ok(())
}

/// Replaces the saved item with the same id, or inserts it where it sits
/// among the drafts, so the saved order follows the order on screen.
fn upsert<T>(saved: &mut Vec<T>, item: T, draft_ids: &[String], id_of: impl Fn(&T) -> &str) {
    let id = id_of(&item).to_string();
    if let Some(slot) = saved.iter_mut().find(|s| id_of(s) == id) {
        *slot = item;
        return;
    }
    let before: &[String] = match draft_ids.iter().position(|d| *d == id) {
        Some(i) => &draft_ids[..i],
        None => draft_ids,
    };
    let at = saved
        .iter()
        .rposition(|s| before.iter().any(|b| b == id_of(s)))
        .map_or(0, |i| i + 1);
    saved.insert(at, item);
}

/// What applying drafts asks the caller to do.
#[derive(Debug, Default)]
pub(super) struct Outcome {
    pub probe_server: Option<(String, String)>,
    pub probe_history: Option<String>,
    /// A server that should become active because no valid one is.
    pub activate: Option<String>,
}

impl SettingsState {
    /// Marks a draft as changed by the user, clearing any earlier problem so
    /// it is checked again.
    pub(super) fn edited(&mut self, block: Block) {
        self.problems.remove(&block);
        self.dirty.insert(block);
    }

    /// Dirty blocks that are ready to be tried, in screen order.
    fn pending(&self, held: Option<&Block>) -> Vec<Block> {
        let servers = self.servers.iter().map(|s| Block::Server(s.id.clone()));
        let targets = self.targets.iter().map(|t| Block::Target(t.id.clone()));
        servers
            .chain((0..KEY_ACTIONS.len()).map(Block::Key))
            .chain([Block::History])
            .chain(targets)
            .chain((0..DIR_LABELS.len()).map(Block::Dir))
            .filter(|b| self.dirty.contains(b) && Some(b) != held && !self.problems.contains_key(b))
            .collect()
    }

    /// Applies every changed draft except the one still being edited.
    pub(super) fn settle(&mut self, settings: &mut AppSettings, held: Option<&Block>) -> Outcome {
        let mut out = Outcome::default();
        for block in self.pending(held) {
            match self.apply(settings, &block, &mut out) {
                Ok(()) => {
                    self.dirty.remove(&block);
                }
                Err(problem) => {
                    self.problems.insert(block, problem);
                }
            }
        }
        out
    }

    fn apply(
        &mut self,
        settings: &mut AppSettings,
        block: &Block,
        out: &mut Outcome,
    ) -> Result<(), Problem> {
        match block {
            Block::Server(id) => {
                let Some(i) = self.servers.iter().position(|s| &s.id == id) else {
                    return Ok(());
                };
                let saved = settings.servers.iter().find(|s| &s.id == id).cloned();
                // An untouched new row is nothing yet, not a mistake.
                if saved.is_none() && is_blank_server(&self.servers[i]) {
                    return Ok(());
                }
                let clean = validate_server(&self.servers[i]).map_err(Problem::Text)?;
                self.servers[i] = clean.clone();
                if saved.as_ref() != Some(&clean) {
                    let url_changed = saved.as_ref().is_none_or(|s| {
                        s.url != clean.url || s.tailscale_url != clean.tailscale_url
                    });
                    if url_changed {
                        self.probe_results.remove(id);
                        self.probe_in_flight.insert(id.clone());
                        out.probe_server = Some((id.clone(), clean.url.clone()));
                    }
                    let ids: Vec<String> = self.servers.iter().map(|s| s.id.clone()).collect();
                    upsert(&mut settings.servers, clean, &ids, |s| &s.id);
                    self.persist_pending = true;
                }
                let has_active = settings
                    .active_server_id
                    .as_ref()
                    .is_some_and(|a| settings.servers.iter().any(|s| &s.id == a));
                if !has_active && out.activate.is_none() {
                    out.activate = Some(id.clone());
                }
            }
            Block::Target(id) => {
                let Some(target) = self.targets.iter().find(|t| &t.id == id).cloned() else {
                    return Ok(());
                };
                validate_target(&target).map_err(Problem::Text)?;
                if !settings.guide_deploy_targets.contains(&target) {
                    let ids: Vec<String> = self.targets.iter().map(|t| t.id.clone()).collect();
                    upsert(&mut settings.guide_deploy_targets, target, &ids, |t| &t.id);
                    self.persist_pending = true;
                }
            }
            Block::Key(i) => {
                let keys = split_keys(&self.keys[*i]);
                let unknown: Vec<&str> = keys
                    .iter()
                    .filter(|k| !crate::player::keybindings::is_valid_binding(k))
                    .map(String::as_str)
                    .collect();
                if !unknown.is_empty() {
                    return Err(Problem::Text(format!(
                        "Unknown key: {}.",
                        unknown.join(", ")
                    )));
                }
                self.keys[*i] = key_text(&keys);
                if *bindings(&settings.keybindings, *i) != keys {
                    *bindings_mut(&mut settings.keybindings, *i) = keys;
                    self.persist_pending = true;
                }
            }
            Block::History => {
                let trimmed = self.history_url.trim();
                let url = (!trimmed.is_empty()).then(|| normalize_server_url(trimmed));
                self.history_url = url.clone().unwrap_or_default();
                if settings.history_service_url != url {
                    self.history_probe_result = None;
                    if let Some(u) = &url {
                        self.history_probe_in_flight = true;
                        out.probe_history = Some(u.clone());
                    }
                    settings.history_service_url = url;
                    self.persist_pending = true;
                }
            }
            Block::Dir(i) => {
                let value = self.dirs[*i].trim().to_string();
                let mut candidate = settings.clone();
                *dir_mut(&mut candidate, *i) = value.clone();
                if candidate == *settings {
                    self.dirs[*i] = value;
                    return Ok(());
                }
                let path = dir_path(&candidate, *i);
                if !value.is_empty() && !path.exists() {
                    return Err(Problem::MissingFolder);
                }
                crate::state::settings::writable(&path).map_err(|e| {
                    Problem::Text(format!("Can't write to this folder: {e}. Pick another."))
                })?;
                self.dirs[*i] = value;
                *settings = candidate;
                self.persist_pending = true;
            }
        }
        Ok(())
    }

    /// Removes a server from the list and from the settings. Returns the
    /// server to switch to when the active one was removed.
    pub(super) fn remove_server(&mut self, settings: &mut AppSettings, id: &str) -> Option<String> {
        let block = Block::Server(id.to_string());
        self.servers.retain(|s| s.id != id);
        self.dirty.remove(&block);
        self.problems.remove(&block);
        let before = settings.servers.len();
        settings.servers.retain(|s| s.id != id);
        if settings.servers.len() == before {
            return None;
        }
        self.persist_pending = true;
        if settings.active_server_id.as_deref() != Some(id) {
            return None;
        }
        // The caller switches, which also drops the removed server's data.
        let next = settings.servers.first().map(|s| s.id.clone());
        if next.is_none() {
            settings.active_server_id = None;
        }
        next
    }

    pub(super) fn remove_target(&mut self, settings: &mut AppSettings, id: &str) {
        let block = Block::Target(id.to_string());
        self.targets.retain(|t| t.id != id);
        self.dirty.remove(&block);
        self.problems.remove(&block);
        let before = settings.guide_deploy_targets.len();
        settings.guide_deploy_targets.retain(|t| t.id != id);
        self.persist_pending |= settings.guide_deploy_targets.len() != before;
    }

    /// Points the URL field and the setting at `url` (or turns history off).
    pub(super) fn set_history_url(&mut self, settings: &mut AppSettings, url: Option<String>) {
        self.history_url_changed(url.as_deref().unwrap_or_default());
        self.history_probe_result = None;
        settings.history_service_url = url;
        self.persist_pending = true;
    }

    /// Re-reads the drafts an import or a reset has overwritten.
    pub(super) fn reload_servers_and_keys(&mut self, settings: &AppSettings) {
        self.servers = settings.servers.clone();
        self.keys = key_texts(&settings.keybindings);
        self.dirty
            .retain(|b| !matches!(b, Block::Server(_) | Block::Key(_)));
        self.problems
            .retain(|b, _| !matches!(b, Block::Server(_) | Block::Key(_)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(id: &str, name: &str, url: &str) -> ServerOption {
        ServerOption {
            id: id.into(),
            name: name.into(),
            url: url.into(),
            tailscale_url: None,
        }
    }

    fn add(state: &mut SettingsState, s: ServerOption) {
        let block = Block::Server(s.id.clone());
        state.servers.push(s);
        state.edited(block);
    }

    fn empty() -> (SettingsState, AppSettings) {
        let settings = AppSettings::default();
        let mut state = SettingsState::new(&settings);
        state.servers.clear();
        (state, settings)
    }

    #[test]
    fn space_survives_a_round_trip_through_the_field() {
        let kb = KeybindingsConfig::default();
        let text = key_text(&kb.play_pause);
        assert_eq!(text, "Space, k");
        assert_eq!(
            split_keys(&text),
            vec!["Space".to_string(), "k".to_string()]
        );
    }

    #[test]
    fn held_block_waits_until_focus_leaves() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "Home", "192.168.1.4:8089/"));
        let held = Block::Server("a".into());
        state.settle(&mut settings, Some(&held));
        assert!(settings.servers.is_empty());
        let out = state.settle(&mut settings, None);
        assert_eq!(
            settings.servers,
            vec![server("a", "Home", "http://192.168.1.4:8089")]
        );
        assert_eq!(out.activate.as_deref(), Some("a"));
        assert!(out.probe_server.is_some());
        assert!(state.dirty.is_empty() && state.persist_pending);
    }

    #[test]
    fn invalid_server_is_kept_and_not_applied() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "Home", "192.168.1.4"));
        state.settle(&mut settings, None);
        assert!(settings.servers.is_empty());
        assert_eq!(state.servers[0].url, "192.168.1.4");
        assert!(state.problems.contains_key(&Block::Server("a".into())));
        state.servers[0].url.push_str(":8089");
        state.edited(Block::Server("a".into()));
        state.settle(&mut settings, None);
        assert_eq!(settings.servers.len(), 1);
        assert!(state.problems.is_empty());
    }

    #[test]
    fn invalid_edit_leaves_the_saved_server_alone() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "Home", "http://h:1"));
        state.settle(&mut settings, None);
        state.servers[0].name.clear();
        state.edited(Block::Server("a".into()));
        state.settle(&mut settings, None);
        assert_eq!(settings.servers[0].name, "Home");
    }

    #[test]
    fn blank_new_row_is_not_a_problem() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "", ""));
        state.settle(&mut settings, None);
        assert!(state.problems.is_empty() && settings.servers.is_empty());
    }

    #[test]
    fn saved_order_follows_screen_order() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "A", "bad"));
        add(&mut state, server("b", "B", "http://b:1"));
        state.settle(&mut settings, None);
        state.servers[0].url = "http://a:1".into();
        state.edited(Block::Server("a".into()));
        state.settle(&mut settings, None);
        let ids: Vec<&str> = settings.servers.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
    }

    #[test]
    fn removing_the_active_server_switches_to_the_next() {
        let (mut state, mut settings) = empty();
        add(&mut state, server("a", "A", "http://a:1"));
        add(&mut state, server("b", "B", "http://b:1"));
        state.settle(&mut settings, None);
        settings.active_server_id = Some("a".into());
        assert_eq!(
            state.remove_server(&mut settings, "a").as_deref(),
            Some("b")
        );
        settings.active_server_id = Some("b".into());
        assert_eq!(state.remove_server(&mut settings, "b"), None);
        assert_eq!(settings.active_server_id, None);
    }

    #[test]
    fn unknown_key_is_rejected_whole() {
        let (mut state, mut settings) = empty();
        state.keys[1] = "ArrowRight, Ctrl+K".into();
        state.edited(Block::Key(1));
        state.settle(&mut settings, None);
        assert_eq!(settings.keybindings, KeybindingsConfig::default());
        assert_eq!(
            state.problems.get(&Block::Key(1)),
            Some(&Problem::Text("Unknown key: Ctrl+K.".into()))
        );
    }

    #[test]
    fn missing_folder_is_not_created() {
        let (mut state, mut settings) = empty();
        let dir = std::env::temp_dir().join(format!("dvrdesk-missing-{}", std::process::id()));
        state.dirs[DIR_DOWNLOADS] = dir.display().to_string();
        state.edited(Block::Dir(DIR_DOWNLOADS));
        state.settle(&mut settings, None);
        assert!(!dir.exists());
        assert_eq!(settings.download_dir, "");
        assert_eq!(
            state.problems.get(&Block::Dir(DIR_DOWNLOADS)),
            Some(&Problem::MissingFolder)
        );
        std::fs::create_dir_all(&dir).unwrap();
        state.edited(Block::Dir(DIR_DOWNLOADS));
        state.settle(&mut settings, None);
        assert_eq!(settings.download_dir, dir.display().to_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn discovered_history_url_replaces_an_unapplied_draft() {
        let (mut state, mut settings) = empty();
        state.history_url = "half".into();
        state.edited(Block::History);
        state.history_url_changed("http://h:8790");
        settings.history_service_url = Some("http://h:8790".into());
        state.settle(&mut settings, None);
        assert_eq!(
            settings.history_service_url.as_deref(),
            Some("http://h:8790")
        );
    }
}
