//! The "mpv is needed" dialog, shown at startup and on Play when libmpv
//! couldn't be loaded. Before this, a missing libmpv made Play silently do
//! nothing. On Windows it offers to download libmpv (`mpv_install`); on
//! Linux it names the package to install.

use crate::theme::{self, palette};
use crate::ui::kit;

#[cfg(windows)]
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct MpvNeededState {
    pub open: bool,
    #[cfg(windows)]
    pub install: Option<Arc<Mutex<crate::mpv_install::InstallState>>>,
}

#[derive(Default)]
pub struct MpvNeededAction {
    /// Caller spawns `mpv_install::install` with this state.
    #[cfg(windows)]
    pub start_download: bool,
    pub restart: bool,
}

pub fn show(ctx: &egui::Context, state: &mut MpvNeededState, load_error: &str) -> MpvNeededAction {
    let mut action = MpvNeededAction::default();
    if !state.open {
        return action;
    }
    let mut open = true;
    egui::Window::new("mpv is needed")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(420.0)
        .open(&mut open)
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            let p = palette();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(kit::icon::WARNING)
                        .size(24.0)
                        .color(p.warn),
                );
                ui.label(
                    egui::RichText::new("DVRDesk can't play video yet")
                        .font(theme::bold(15.0))
                        .color(p.fg),
                );
            });
            ui.add_space(6.0);
            body(ui, state, &mut action);
            ui.add_space(6.0);
            egui::CollapsingHeader::new("Details").show(ui, |ui| {
                ui.label(
                    egui::RichText::new(load_error)
                        .text_style(egui::TextStyle::Small)
                        .color(p.fg_muted),
                );
            });
        });
    if !open {
        state.open = false;
    }
    action
}

#[cfg(windows)]
fn body(ui: &mut egui::Ui, state: &mut MpvNeededState, action: &mut MpvNeededAction) {
    use crate::mpv_install::InstallState;

    let p = palette();
    ui.label(
        "mpv, the video player DVRDesk uses, isn't installed on this PC. DVRDesk can \
         download it for you (about 30 MB) from the mpv builds published at \
         github.com/shinchiro/mpv-winbuild-cmake.",
    );
    ui.add_space(8.0);
    let current = state.install.as_ref().map(|s| s.lock().unwrap().clone());
    match current {
        None | Some(InstallState::Failed(_)) => {
            if let Some(InstallState::Failed(e)) = &current {
                ui.colored_label(p.danger, e);
                ui.add_space(4.0);
            }
            ui.horizontal(|ui| {
                let label = if current.is_some() {
                    "Try again"
                } else {
                    "Download mpv"
                };
                if kit::primary_button(ui, Some(kit::icon::DOWNLOAD), label).clicked() {
                    action.start_download = true;
                }
                if kit::button(ui, None, "Not now").clicked() {
                    state.open = false;
                }
            });
        }
        Some(InstallState::Starting) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding the latest mpv…");
            });
        }
        Some(InstallState::Downloading { done, total }) => {
            let fraction = if total > 0 {
                done as f32 / total as f32
            } else {
                0.0
            };
            ui.add(egui::ProgressBar::new(fraction).text(format!(
                "Downloading… {:.1} of {:.1} MB",
                done as f64 / 1_048_576.0,
                total as f64 / 1_048_576.0
            )));
        }
        Some(InstallState::Extracting) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Unpacking…");
            });
        }
        Some(InstallState::Done { vulkan_missing }) => {
            ui.colored_label(p.ok, "mpv is installed. Restart DVRDesk to start using it.");
            if vulkan_missing {
                ui.colored_label(
                    p.warn,
                    "This PC's graphics driver doesn't include Vulkan, which mpv needs. If video \
                     still doesn't play after restarting, update your graphics driver.",
                );
            }
            if kit::primary_button(ui, Some(kit::icon::REFRESH), "Restart DVRDesk").clicked() {
                action.restart = true;
            }
        }
    }
}

#[cfg(not(windows))]
fn body(ui: &mut egui::Ui, state: &mut MpvNeededState, _action: &mut MpvNeededAction) {
    let p = palette();
    ui.label(
        "The mpv library (libmpv) isn't installed, so DVRDesk has nothing to play video \
         with. Install it with your package manager, then restart DVRDesk.",
    );
    ui.add_space(8.0);
    let arch = "sudo pacman -S mpv";
    ui.horizontal(|ui| {
        egui::Frame::none()
            .fill(p.sunken)
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(theme::small_radius())
            .inner_margin(egui::Margin::symmetric(8.0, 4.0))
            .show(ui, |ui| {
                ui.label(egui::RichText::new(arch).monospace().color(p.fg));
            });
        if kit::primary_button(ui, Some(kit::icon::CHECK), "Copy command").clicked() {
            ui.ctx().copy_text(arch.to_string());
        }
    });
    ui.label(
        egui::RichText::new("Arch and Omarchy")
            .text_style(egui::TextStyle::Small)
            .color(p.fg_muted),
    );
    ui.add_space(6.0);
    for (distro, cmd) in [
        ("Debian and Ubuntu", "sudo apt install libmpv2"),
        ("Fedora", "sudo dnf install mpv-libs"),
    ] {
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(format!("{distro}:")).color(p.fg_dim));
            ui.label(egui::RichText::new(cmd).monospace().color(p.fg));
        });
    }
    ui.add_space(8.0);
    if kit::button(ui, None, "Close").clicked() {
        state.open = false;
    }
}
