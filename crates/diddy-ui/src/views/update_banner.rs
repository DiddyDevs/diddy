use diddy_core::UpdateOutcome;
use gpui::prelude::*;
use gpui::{App, Div, Entity, FontWeight, div, px};

use crate::components::{Button, IconButton, focus, h_flex, v_flex};
use crate::icons::Icon;
use crate::outside_link_model::restart_arguments;
use crate::settings as prefs;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::update_model::{Installed, Notice, Phase};

/// What the card says: the headline's bold part, the rest of it and the line
/// below.
#[derive(Debug, PartialEq, Eq)]
struct Wording {
    name: String,
    headline: &'static str,
    detail: String,
}

/// `current` is the running version.
fn wording(phase: &Phase, version: &str, current: &str) -> Wording {
    let name = diddy_i18n::t!("Diddy {{version}}", version = version);
    let you_have = diddy_i18n::t!("You have {{current}}.", current = current);
    let (headline, detail) = match phase {
        Phase::Available => (diddy_i18n::t!("is available"), you_have),
        Phase::Downloading => (diddy_i18n::t!("is downloading…"), you_have),
        Phase::Failed => (diddy_i18n::t!("couldn’t be installed"), you_have),
        Phase::RestartReady(_) => (
            diddy_i18n::t!("is ready"),
            diddy_i18n::t!("Restart to use it.").into(),
        ),
        Phase::DiskImageOpened => (
            diddy_i18n::t!("is ready"),
            diddy_i18n::t!("Quit Diddy, then drag the new app into Applications.").into(),
        ),
    };
    Wording {
        name,
        headline,
        detail,
    }
}

/// The release in one line, under "Latest version" in the settings.
pub(crate) fn status_line(phase: &Phase, version: &str) -> String {
    match phase {
        Phase::Available => diddy_i18n::t!("Diddy {{version}} is available.", version = version),
        Phase::Downloading => {
            diddy_i18n::t!("Diddy {{version}} is downloading…", version = version)
        }
        Phase::Failed => diddy_i18n::t!(
            "Diddy {{version}} couldn’t be installed.",
            version = version
        ),
        Phase::RestartReady(_) => diddy_i18n::t!(
            "Diddy {{version}} is ready. Restart to use it.",
            version = version
        ),
        Phase::DiskImageOpened => diddy_i18n::t!(
            "Diddy {{version}} is ready. Quit Diddy, then drag the new app into Applications.",
            version = version
        ),
    }
}

/// The pill: "Update" installs in place, "Download" opens the release page when
/// no installer fits this system.
fn action_label(phase: &Phase, has_asset: bool) -> Option<&'static str> {
    match phase {
        Phase::Available if has_asset => Some(diddy_i18n::t!("Update")),
        Phase::Available => Some(diddy_i18n::t!("Download")),
        Phase::Downloading => Some(diddy_i18n::t!("Downloading…")),
        Phase::Failed if has_asset => Some(diddy_i18n::t!("Retry")),
        Phase::Failed => Some(diddy_i18n::t!("Download")),
        Phase::RestartReady(_) => Some(diddy_i18n::t!("Restart now")),
        Phase::DiskImageOpened => None,
    }
}

/// Closes the card, for this session or, with `skip`, for good: the version
/// is not announced again (Settings → About → "Check now" still finds it).
fn dismiss(state: &Entity<AppState>, skip: bool, cx: &mut App) {
    let skipped = state.update(cx, |state, cx| {
        cx.notify();
        state.updates.close(skip)
    });
    if let Some(version) = skipped {
        prefs::edit(cx, |s| s.skipped_update_version = version);
    }
}

/// The button that takes `notice` one step further, on the card and in the
/// settings. None when nothing is left to press.
pub(crate) fn action_button(
    id: &'static str,
    state: &Entity<AppState>,
    notice: &Notice,
) -> Option<Button> {
    let label = action_label(&notice.phase, notice.asset.is_some())?;
    let button = Button::new(id, label)
        .primary()
        .loading(notice.phase == Phase::Downloading);
    Some(match &notice.phase {
        Phase::RestartReady(path) => {
            let path = path.clone();
            button.on_click(move |_, _, cx| {
                cx.set_restart_path(path.clone());
                cx.set_restart_arguments(restart_arguments(std::env::args_os().skip(1).collect()));
                cx.restart();
            })
        }
        _ if notice.asset.is_some() => {
            let state = state.clone();
            button.on_click(move |_, _, cx| state.update(cx, install))
        }
        _ => {
            let url = notice.notes_url.clone();
            button.on_click(move |_, _, cx| cx.open_url(&url))
        }
    })
}

pub(super) fn render(state: &Entity<AppState>, cx: &App) -> Option<Div> {
    let channel = prefs::get(cx).update_channel;
    let notice = state.read(cx).updates.card(channel)?;
    crate::plugin_page::cover();
    let theme = cx.theme();
    let words = wording(&notice.phase, &notice.version, env!("CARGO_PKG_VERSION"));
    let action = action_button("update-action", state, notice);
    let link = |id: &'static str, label: &'static str| {
        let link = div()
            .id(id)
            .rounded(radius::SMALL)
            .cursor_pointer()
            .text_color(theme.link)
            .hover(|el| el.underline())
            .child(label);
        focus::control(link, theme)
    };
    let release_notes = notice.asset.is_some().then(|| {
        let url = notice.notes_url.clone();
        link("update-release-notes", diddy_i18n::t!("Release notes"))
            .on_click(move |_, _, cx| cx.open_url(&url))
    });
    let skip = notice.phase.skippable().then(|| {
        let state = state.clone();
        link("skip-update", diddy_i18n::t!("Skip this version"))
            .on_click(move |_, _, cx| dismiss(&state, true, cx))
    });
    let close = {
        let state = state.clone();
        IconButton::new("dismiss-update", Icon::Cross, diddy_i18n::t!("Close"))
            .on_click(move |_, _, cx| dismiss(&state, false, cx))
    };
    Some(
        h_flex()
            .absolute()
            .right(px(16.))
            .bottom(px(16.))
            .occlude()
            .max_w(px(480.))
            .gap(px(12.))
            .py(px(8.))
            .pl(px(16.))
            .pr(px(8.))
            .rounded(radius::ROW)
            .bg(theme.popover)
            .text_color(theme.foreground)
            .border_1()
            .border_color(theme.rim)
            .shadow(theme.shadow_2())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(4.))
                            .text_size(fs(font_size::BODY))
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(words.name))
                            .child(words.headline),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(words.detail)
                            .children(release_notes)
                            .children(skip),
                    ),
            )
            .children(action)
            .child(close),
    )
}

fn install(state: &mut AppState, cx: &mut Context<AppState>) {
    let Some(asset) = state.updates.start_install() else {
        return;
    };
    cx.notify();
    let install = state.core().install_update(asset);
    cx.spawn(async move |this, cx| {
        let result = install.await;
        let _ = this.update(cx, |state, cx| {
            state.updates.installed(match result {
                Ok(UpdateOutcome::RestartAppImage(path)) => Installed::Restart(path),
                Ok(UpdateOutcome::DiskImageOpened) => Installed::DiskImage,
                Ok(UpdateOutcome::QuitForInstaller) => {
                    cx.quit();
                    Installed::Quit
                }
                Err(error) => {
                    tracing::warn!("Diddy update failed: {error:#}");
                    Installed::Failed
                }
            });
            cx.notify();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn words_the_card_per_phase() {
        let available = wording(&Phase::Available, "1.5.1", "1.5.0");
        assert_eq!(available.name, "Diddy 1.5.1");
        assert_eq!(available.headline, "is available");
        assert_eq!(available.detail, "You have 1.5.0.");
        assert_eq!(
            wording(&Phase::Failed, "1.5.1", "1.5.0").headline,
            "couldn’t be installed"
        );
        assert_eq!(
            wording(&Phase::RestartReady(PathBuf::new()), "1.5.1", "1.5.0").detail,
            "Restart to use it."
        );
    }

    #[test]
    fn picks_the_pill_by_phase_and_installer() {
        assert_eq!(action_label(&Phase::Available, true), Some("Update"));
        assert_eq!(action_label(&Phase::Available, false), Some("Download"));
        assert_eq!(action_label(&Phase::Failed, true), Some("Retry"));
        assert_eq!(action_label(&Phase::Failed, false), Some("Download"));
        assert_eq!(
            action_label(&Phase::Downloading, true),
            Some("Downloading…")
        );
        assert_eq!(
            action_label(&Phase::RestartReady(PathBuf::new()), true),
            Some("Restart now")
        );
        assert_eq!(action_label(&Phase::DiskImageOpened, true), None);
    }
}
