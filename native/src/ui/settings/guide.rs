//! The guide history page: where the Live guide reads past programs from,
//! and installing the service that records them.

use egui::{RichText, Ui};

use super::drafts::{self, Block};
use super::form::{self, Cmd, Confirm, Form, Note};
use super::pages::problem_note;
use super::{new_deploy_id, Page};
use crate::deploy::DeployStatus;
use crate::state::settings::{DeployKind, DeployTarget};
use crate::theme::{self, palette};
use crate::ui::kit::{self, icon};

/// `DeployTarget` id for the one-click install on this PC, kept apart from
/// the ids of the configurable targets.
const THIS_PC_TARGET_ID: &str = "this-pc";

/// The one-click target, configured from the active server.
fn this_pc_target(page: &Page) -> Option<DeployTarget> {
    page.settings
        .servers
        .iter()
        .find(|s| Some(&s.id) == page.settings.active_server_id.as_ref())
        .map(|s| DeployTarget::new_local(THIS_PC_TARGET_ID.to_string(), s.url.clone()))
}

/// Follows the install on this PC whichever page is showing: points the URL
/// at it once it runs, and forgets a local URL once it is uninstalled.
pub(super) fn sync_this_pc(page: &mut Page) {
    match page.deploys.status(THIS_PC_TARGET_ID) {
        Some(DeployStatus::Running { .. }) => {
            page.state.this_pc_removed_seen = false;
            if page.state.this_pc_install_pending {
                page.state.this_pc_install_pending = false;
                if let Some(t) = this_pc_target(page) {
                    let url = format!("http://127.0.0.1:{}", t.listen_port);
                    page.state.set_history_url(page.settings, Some(url));
                }
            }
        }
        Some(DeployStatus::ConnectionFailed(_)) | Some(DeployStatus::Failed(_)) => {
            page.state.this_pc_install_pending = false;
        }
        Some(DeployStatus::Removed) => {
            // Once per uninstall, so a local URL typed afterwards stays.
            if !page.state.this_pc_removed_seen {
                page.state.this_pc_removed_seen = true;
                let local = page
                    .settings
                    .history_service_url
                    .as_deref()
                    .is_some_and(|u| u.starts_with("http://127.0.0.1:"));
                if local {
                    page.state.set_history_url(page.settings, None);
                }
            }
        }
        _ => page.state.this_pc_removed_seen = false,
    }
}

pub(super) fn show(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    service_url(page, ui, f);
    this_pc(page, ui, f);
    other_machines(page, ui, f);
}

fn service_url(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let p = palette();
    f.block = Some(Block::History);
    let note = problem_note(
        page.state.problems.get(&Block::History),
        Note::help("Leave blank to turn off. Found by itself when it runs on the DVR's computer."),
    );
    f.row(ui, "Service URL", |ui, f| {
        if f.field(
            ui,
            "history_url",
            &mut page.state.history_url,
            "http://192.168.1.4:8790",
            440.0,
            false,
            false,
        ) {
            page.state.edited(Block::History);
        }
        form::show_note(ui, note);
        ui.horizontal_wrapped(|ui| {
            let hot = f.hot(Cmd::Test);
            if f.button(ui, Some(icon::REFRESH), "Test") || hot {
                let url = drafts::normalize_server_url(&page.state.history_url);
                if !url.is_empty() {
                    page.state.history_probe_in_flight = true;
                    page.state.history_probe_result = None;
                    page.action.probe_history_service = Some(url);
                }
            }
            if page.state.history_probe_in_flight {
                kit::pill(ui, "Checking…", p.fg_dim);
            } else {
                match &page.state.history_probe_result {
                    Some(Ok(())) => {
                        kit::pill(ui, "Reachable", p.ok);
                    }
                    Some(Err(_)) => {
                        kit::pill(ui, "Unreachable", p.danger);
                    }
                    None => {}
                }
            }
        });
        if let Some(Err(e)) = &page.state.history_probe_result {
            form::show_note(
                ui,
                Note::Problem(format!(
                    "{e}. Check the URL and that the service is running."
                )),
            );
        }
    });
    f.block = None;
}

fn this_pc(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    let p = palette();
    form::section(ui, "This PC");
    form::help(
        ui,
        "Best on the computer that runs Channels DVR, or one that stays on. The service starts \
         with it, and DVRDesk on your other computers finds it when it shares the DVR's computer.",
    );
    if cfg!(windows) {
        form::help(ui, "Windows will ask for administrator permission.");
    }

    let target = this_pc_target(page);
    let status = page.deploys.status(THIS_PC_TARGET_ID);
    let ready = target.is_some() && !status.as_ref().is_some_and(is_busy);

    f.actions(ui, |ui, f| {
        ui.add_enabled_ui(ready, |ui| {
            if f.primary(ui, Some(icon::DOWNLOAD), "Install on this PC") {
                if let Some(t) = &target {
                    page.state.this_pc_install_pending = true;
                    page.action.run_deploy_target = Some((t.id.clone(), t.clone()));
                }
            }
            if f.button(ui, None, "Check") {
                if let Some(t) = &target {
                    page.action.check_deploy_status = Some((t.id.clone(), t.clone()));
                }
            }
            let key = Confirm::Uninstall(THIS_PC_TARGET_ID.into());
            if f.confirm_button(ui, key, Some(icon::TRASH), "Uninstall", false) {
                if let Some(t) = &target {
                    page.action.remove_deploy_target = Some((t.id.clone(), t.clone()));
                }
            }
        });
    });
    if target.is_none() {
        form::help(ui, "Add a server first.");
    }

    let line = match status {
        None | Some(DeployStatus::ConnectionOk { .. }) => None,
        Some(DeployStatus::TestingConnection) => Some(("Checking…".to_string(), p.fg_dim)),
        Some(DeployStatus::ConnectionFailed(e)) | Some(DeployStatus::Failed(e)) => {
            Some((e, p.danger))
        }
        Some(DeployStatus::Transferring) | Some(DeployStatus::Installing) => {
            Some(("Installing…".to_string(), p.fg_dim))
        }
        Some(DeployStatus::HealthChecking) => Some(("Starting…".to_string(), p.fg_dim)),
        Some(DeployStatus::Running {
            programs_cached,
            warning,
        }) => {
            form::text(
                ui,
                &format!("Running on this PC. {programs_cached} programs recorded so far."),
                p.ok,
            );
            warning.map(|w| (w, p.warn))
        }
        Some(DeployStatus::Removing) => Some(("Uninstalling…".to_string(), p.fg_dim)),
        Some(DeployStatus::Removed) => Some(("Uninstalled from this PC.".to_string(), p.fg_dim)),
    };
    if let Some((text, color)) = line {
        form::text(ui, &text, color);
    }
}

fn is_busy(status: &DeployStatus) -> bool {
    matches!(
        status,
        DeployStatus::TestingConnection
            | DeployStatus::Transferring
            | DeployStatus::Installing
            | DeployStatus::HealthChecking
            | DeployStatus::Removing
    )
}

fn other_machines(page: &mut Page, ui: &mut Ui, f: &mut Form) {
    ui.add_space(12.0);
    let mut open = page.state.show_targets || f.cmd == Some(Cmd::Add);
    f.disclosure(ui, "Other machines and custom installs", &mut open);
    page.state.show_targets = open;
    if !open {
        return;
    }
    form::help(
        ui,
        "Install on another Linux computer over SSH, or here with custom settings. SSH uses your \
         key or ssh-agent, never a password. The computer needs the same CPU type as this one.",
    );
    ui.add_space(4.0);

    let mut remove: Option<String> = None;
    for i in 0..page.state.targets.len() {
        let Some(mut t) = page.state.targets.get(i).cloned() else {
            break;
        };
        let before = t.clone();
        let block = Block::Target(t.id.clone());
        f.block = Some(block.clone());
        target_fields(page, ui, f, &mut t, &block);
        if t != before {
            page.state.targets[i] = t.clone();
            page.state.edited(block.clone());
        }
        target_actions(page, ui, f, &t, &mut remove);
        target_status(page, ui, f, &t);
        f.block = None;
        form::rule(ui);
    }
    if let Some(id) = remove {
        page.state.remove_target(page.settings, &id);
        ui.ctx().request_repaint();
    }

    let mut add = f.cmd == Some(Cmd::Add);
    form::indent(ui, |ui| add |= f.button(ui, Some(icon::PLUS), "Add target"));
    if add {
        let dvr_url = this_pc_target(page)
            .map(|t| t.dvr_server_url)
            .unwrap_or_default();
        let id = new_deploy_id();
        let block = Block::Target(id.clone());
        page.state.focus_new = Some(block.clone());
        page.state
            .targets
            .push(DeployTarget::new_local(id, dvr_url));
        page.state.edited(block);
        ui.ctx().request_repaint();
    }
}

fn target_fields(page: &mut Page, ui: &mut Ui, f: &mut Form, t: &mut DeployTarget, block: &Block) {
    let id = t.id.clone();
    let focus = page.state.focus_new.as_ref() == Some(block);
    if focus {
        page.state.focus_new = None;
    }
    form::indent(ui, |ui| {
        let name = if t.name.trim().is_empty() {
            "New target"
        } else {
            &t.name
        };
        ui.add(
            egui::Label::new(
                RichText::new(format!("{}  {name}", icon::SERVER)).font(theme::bold(13.0)),
            )
            .truncate(),
        );
    });
    let note = problem_note(page.state.problems.get(block), Note::None);
    f.text_row(
        ui,
        "Name",
        ("dep_name", &id),
        &mut t.name,
        "This machine",
        note,
        focus,
    );
    f.row(ui, "Runs on", |ui, f| {
        ui.horizontal_wrapped(|ui| {
            if f.choice(ui, t.kind == DeployKind::Local, "This machine") {
                t.kind = DeployKind::Local;
            }
            if f.choice(ui, t.kind == DeployKind::Remote, "Remote (SSH)") {
                t.kind = DeployKind::Remote;
            }
        });
    });
    if t.kind == DeployKind::Remote {
        let none = || Note::None;
        f.text_row(
            ui,
            "SSH host",
            ("dep_host", &id),
            &mut t.ssh_host,
            "nas.local",
            none(),
            false,
        );
        f.row(ui, "SSH port", |ui, f| {
            f.number(ui, &mut t.ssh_port, 1..=65535, "");
        });
        f.text_row(
            ui,
            "SSH user",
            ("dep_user", &id),
            &mut t.ssh_user,
            "pi",
            none(),
            false,
        );
        f.text_row(
            ui,
            "SSH key",
            ("dep_key", &id),
            &mut t.ssh_key_path,
            "Blank uses ssh-agent",
            none(),
            false,
        );
        f.text_row(
            ui,
            "Install folder",
            ("dep_dir", &id),
            &mut t.remote_install_dir,
            "~/.dvrdesk-guide-history-service",
            none(),
            false,
        );
    }

    let mut advanced = page.state.advanced.contains(&id);
    f.disclosure(ui, "Advanced", &mut advanced);
    if advanced {
        page.state.advanced.insert(id.clone());
        f.text_row(
            ui,
            "DVR server URL",
            ("dep_dvr", &id),
            &mut t.dvr_server_url,
            "http://192.168.1.4:8089",
            Note::help("The Channels DVR server this install records from."),
            false,
        );
        f.row(ui, "Poll interval", |ui, f| {
            f.number(ui, &mut t.poll_secs, 60..=86_400, "s");
        });
        f.row(ui, "Keep history for", |ui, f| {
            f.number(ui, &mut t.retention_secs, 3_600..=2_592_000, "s");
        });
        f.row(ui, "Fetch window", |ui, f| {
            f.number(ui, &mut t.fetch_window_secs, 600..=86_400, "s");
        });
        f.row(ui, "Listen port", |ui, f| {
            f.number(ui, &mut t.listen_port, 1..=65535, "");
        });
    } else {
        page.state.advanced.remove(&id);
    }
}

fn target_actions(
    page: &mut Page,
    ui: &mut Ui,
    f: &mut Form,
    t: &DeployTarget,
    remove: &mut Option<String>,
) {
    let request = || Some((t.id.clone(), t.clone()));
    f.actions(ui, |ui, f| {
        let hot = f.hot(Cmd::Test);
        if f.button(ui, Some(icon::REFRESH), "Test connection") || hot {
            page.action.test_deploy_target = request();
        }
        if f.primary(ui, None, "Deploy") {
            page.action.run_deploy_target = request();
        }
        if f.button(ui, None, "Check status") {
            page.action.check_deploy_status = request();
        }
        if f.confirm_button(
            ui,
            Confirm::Uninstall(t.id.clone()),
            None,
            "Uninstall",
            false,
        ) {
            page.action.remove_deploy_target = request();
        }
        let hot = f.hot(Cmd::Delete);
        if f.confirm_button(
            ui,
            Confirm::RemoveTarget(t.id.clone()),
            Some(icon::TRASH),
            "Remove from list",
            hot,
        ) {
            *remove = Some(t.id.clone());
        }
    });
}

fn target_status(page: &mut Page, ui: &mut Ui, f: &mut Form, t: &DeployTarget) {
    let p = palette();
    let (text, color) = match page.deploys.status(&t.id) {
        None => return,
        Some(DeployStatus::TestingConnection) => ("Testing connection…".to_string(), p.fg_dim),
        Some(DeployStatus::ConnectionOk { remote_arch }) => {
            (format!("Reachable ({remote_arch}). Ready to deploy."), p.ok)
        }
        Some(DeployStatus::ConnectionFailed(e)) => (
            format!("Connection failed: {e}. Check the host, port and SSH key."),
            p.danger,
        ),
        Some(DeployStatus::Transferring) => ("Copying the service…".to_string(), p.fg_dim),
        Some(DeployStatus::Installing) => ("Installing the service…".to_string(), p.fg_dim),
        Some(DeployStatus::HealthChecking) => ("Checking the service…".to_string(), p.fg_dim),
        Some(DeployStatus::Running {
            programs_cached,
            warning,
        }) => {
            form::text(
                ui,
                &format!("Running. {programs_cached} programs cached."),
                p.ok,
            );
            if let Some(w) = &warning {
                form::text(ui, w, p.warn);
            }
            form::indent(ui, |ui| {
                if f.button(ui, None, "Use for guide history") {
                    let host = match t.kind {
                        DeployKind::Local => "127.0.0.1",
                        DeployKind::Remote => t.ssh_host.as_str(),
                    };
                    let url = format!("http://{host}:{}", t.listen_port);
                    page.state.set_history_url(page.settings, Some(url));
                }
            });
            return;
        }
        Some(DeployStatus::Failed(e)) => (format!("Failed: {e}"), p.danger),
        Some(DeployStatus::Removing) => ("Removing…".to_string(), p.fg_dim),
        Some(DeployStatus::Removed) => ("Removed.".to_string(), p.fg_dim),
    };
    form::text(ui, &text, color);
}
