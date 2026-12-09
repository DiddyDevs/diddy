use std::path::PathBuf;

use diddy_core::{UpdateAsset, UpdateOutcome};
use gpui::prelude::*;
use gpui::{App, Div, Entity, div};

use crate::components::{Button, h_flex};
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

#[derive(Default)]
pub(crate) struct Updates(Option<Notice>);

struct Notice {
    version: String,
    notes_url: String,
    asset: Option<UpdateAsset>,
    phase: Phase,
}

enum Phase {
    Available,
    Downloading,
    Failed,
    RestartReady(PathBuf),
    DiskImageOpened,
    Dismissed,
}

impl Updates {
    pub(crate) fn announce(
        &mut self,
        version: String,
        notes_url: String,
        asset: Option<UpdateAsset>,
    ) {
        if let Some(notice) = &mut self.0 {
            if matches!(notice.phase, Phase::Downloading | Phase::RestartReady(_)) {
                return;
            }
            if notice.version == version {
                notice.asset = asset;
                return;
            }
        }
        self.0 = Some(Notice {
            version,
            notes_url,
            asset,
            phase: Phase::Available,
        });
    }
}

pub(super) fn render(state: &Entity<AppState>, cx: &App) -> Option<Div> {
    let notice = state.read(cx).updates.0.as_ref()?;
    let theme = cx.theme();
    let action = match &notice.phase {
        Phase::Available | Phase::Downloading | Phase::Failed if notice.asset.is_some() => {
            let state = state.clone();
            let label = match notice.phase {
                Phase::Downloading => "Downloading…",
                Phase::Failed => "Retry",
                _ => "Update",
            };
            Some(
                Button::new("install-update", label)
                    .primary()
                    .loading(matches!(notice.phase, Phase::Downloading))
                    .on_click(move |_, _, cx| state.update(cx, install)),
            )
        }
        Phase::RestartReady(path) => {
            let path = path.clone();
            Some(
                Button::new("restart-for-update", "Restart now")
                    .primary()
                    .on_click(move |_, _, cx| {
                        cx.set_restart_path(path.clone());
                        cx.set_restart_arguments(std::env::args_os().skip(1).collect());
                        cx.restart();
                    }),
            )
        }
        Phase::Dismissed => return None,
        _ => None,
    };
    let message = match notice.phase {
        Phase::Failed => format!("Couldn’t install Diddy {}.", notice.version),
        Phase::RestartReady(_) => format!("Restart to use Diddy {}.", notice.version),
        Phase::DiskImageOpened => "Quit Diddy, then drag the new app into Applications.".into(),
        _ => format!("Diddy {} is available", notice.version),
    };
    let release_notes = {
        let url = notice.notes_url.clone();
        Button::new("update-release-notes", "Release notes")
            .on_click(move |_, _, cx| cx.open_url(&url))
    };
    let later = {
        let state = state.clone();
        let label = if matches!(notice.phase, Phase::DiskImageOpened) {
            "Dismiss"
        } else {
            "Later"
        };
        Button::new("dismiss-update", label)
            .disabled(matches!(notice.phase, Phase::Downloading))
            .on_click(move |_, _, cx| {
                state.update(cx, |state, cx| {
                    if let Some(notice) = &mut state.updates.0
                        && !matches!(notice.phase, Phase::Downloading)
                    {
                        notice.phase = Phase::Dismissed;
                        cx.notify();
                    }
                });
            })
    };
    Some(
        h_flex()
            .flex_wrap()
            .px_4()
            .py_2()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .child(div().flex_1().text_sm().child(message))
            .children(action)
            .child(release_notes)
            .child(later),
    )
}

fn install(state: &mut AppState, cx: &mut Context<AppState>) {
    let Some(notice) = &mut state.updates.0 else {
        return;
    };
    let Some(asset) = notice.asset.clone() else {
        return;
    };
    if !matches!(notice.phase, Phase::Available | Phase::Failed) {
        return;
    }
    notice.phase = Phase::Downloading;
    cx.notify();
    let install = state.core().install_update(asset);
    cx.spawn(async move |this, cx| {
        let result = install.await;
        let _ = this.update(cx, |state, cx| {
            if let Some(notice) = &mut state.updates.0 {
                notice.phase = match result {
                    Ok(UpdateOutcome::RestartAppImage(path)) => Phase::RestartReady(path),
                    Ok(UpdateOutcome::DiskImageOpened) => Phase::DiskImageOpened,
                    Ok(UpdateOutcome::QuitForInstaller) => {
                        cx.quit();
                        Phase::Dismissed
                    }
                    Err(error) => {
                        tracing::warn!("Diddy update failed: {error:#}");
                        Phase::Failed
                    }
                };
                cx.notify();
            }
        });
    })
    .detach();
}
