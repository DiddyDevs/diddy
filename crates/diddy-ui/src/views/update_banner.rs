use std::path::PathBuf;

use diddy_core::{UpdateAsset, UpdateOutcome, is_skipped_update};
use gpui::prelude::*;
use gpui::{App, Div, Entity, FontWeight, div, px};

use crate::components::{Button, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::settings as prefs;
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
    /// Shows a release unless the user skipped that version. While one is being
    /// installed, a newer announcement waits for the next hourly check.
    ///
    /// `requested` is a check the user asked for ("Check now"): it shows the
    /// release even if it was skipped or its card closed.
    pub(crate) fn announce(
        &mut self,
        version: String,
        notes_url: String,
        asset: Option<UpdateAsset>,
        skipped: &str,
        requested: bool,
    ) {
        if !requested && is_skipped_update(&version, skipped) {
            return;
        }
        if let Some(notice) = &mut self.0 {
            if matches!(notice.phase, Phase::Downloading | Phase::RestartReady(_)) {
                return;
            }
            if notice.version == version {
                notice.asset = asset;
                if requested && matches!(notice.phase, Phase::Dismissed) {
                    notice.phase = Phase::Available;
                }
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

/// What the card says: the headline's bold part, the rest of it and the line
/// below. `current` is the running version.
#[derive(Debug, PartialEq, Eq)]
struct Wording {
    name: String,
    headline: &'static str,
    detail: String,
}

fn wording(phase: &Phase, version: &str, current: &str) -> Wording {
    let name = diddy_i18n::t!("Diddy {{version}}", version = version);
    let you_have = diddy_i18n::t!("You have {{current}}.", current = current);
    let (headline, detail) = match phase {
        Phase::Available | Phase::Dismissed => (diddy_i18n::t!("is available"), you_have),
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
        Phase::DiskImageOpened | Phase::Dismissed => None,
    }
}

/// "Skip this version" is offered while the version is only offered; the ✕
/// closes the card for this session only.
fn skips_version(phase: &Phase) -> bool {
    matches!(phase, Phase::Available | Phase::Failed)
}

/// Closes the card, for this session or, with `skip`, for good: the version
/// is not announced again (Settings → About → "Check now" still finds it).
fn dismiss(state: &Entity<AppState>, skip: bool, cx: &mut App) {
    let skipped = state.update(cx, |state, cx| {
        let notice = state.updates.0.as_mut()?;
        if matches!(notice.phase, Phase::Downloading) {
            return None;
        }
        let skipped = (skip && skips_version(&notice.phase)).then(|| notice.version.clone());
        notice.phase = Phase::Dismissed;
        cx.notify();
        skipped
    });
    if let Some(version) = skipped {
        prefs::edit(cx, |s| s.skipped_update_version = version);
    }
}

pub(super) fn render(state: &Entity<AppState>, cx: &App) -> Option<Div> {
    let notice = state.read(cx).updates.0.as_ref()?;
    if !prefs::current(cx).update_channel.offers(&notice.version)
        && !matches!(notice.phase, Phase::Downloading | Phase::RestartReady(_))
    {
        return None;
    }
    if matches!(notice.phase, Phase::Dismissed) {
        return None;
    }
    crate::plugin_page::cover();
    let theme = cx.theme();
    let words = wording(&notice.phase, &notice.version, env!("CARGO_PKG_VERSION"));
    let pill = action_label(&notice.phase, notice.asset.is_some()).map(|label| {
        let button = Button::new("update-action", label)
            .primary()
            .pill()
            .loading(matches!(notice.phase, Phase::Downloading));
        match &notice.phase {
            Phase::RestartReady(path) => {
                let path = path.clone();
                button.on_click(move |_, _, cx| {
                    cx.set_restart_path(path.clone());
                    cx.set_restart_arguments(std::env::args_os().skip(1).collect());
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
        }
    });
    let release_notes = notice.asset.is_some().then(|| {
        let url = notice.notes_url.clone();
        div()
            .id("update-release-notes")
            .cursor_pointer()
            .text_color(theme.link)
            .child(diddy_i18n::t!("Release notes"))
            .on_click(move |_, _, cx| cx.open_url(&url))
    });
    let skip = skips_version(&notice.phase).then(|| {
        let state = state.clone();
        div()
            .id("skip-update")
            .cursor_pointer()
            .text_color(theme.link)
            .child(diddy_i18n::t!("Skip this version"))
            .on_click(move |_, _, cx| dismiss(&state, true, cx))
    });
    let dismiss = {
        let state = state.clone();
        div()
            .id("dismiss-update")
            .flex_none()
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|style| style.bg(theme.ghost_hover))
            .tooltip(|_, cx| Tooltip::text(diddy_i18n::t!("Close"), cx))
            .child(icon(Icon::Cross, px(16.)))
            .on_click(move |_, _, cx| dismiss(&state, false, cx))
    };
    Some(
        h_flex()
            .absolute()
            .right(px(16.))
            .bottom(px(16.))
            .occlude()
            .max_w(px(360.))
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .pl(px(12.))
            .pr(px(8.))
            .rounded(px(14.))
            .bg(theme.surface_variant)
            .text_color(theme.surface_variant_on)
            .border_1()
            .border_color(theme.surface_variant_line)
            .shadow(theme.shadow_2())
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .child(div().font_weight(FontWeight::BOLD).child(words.name))
                            .child(words.headline),
                    )
                    .child(
                        h_flex()
                            .flex_wrap()
                            .gap(px(6.))
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(words.detail)
                            .children(release_notes)
                            .children(skip),
                    ),
            )
            .children(pill)
            .child(dismiss),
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

#[cfg(test)]
mod tests {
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

    #[test]
    fn only_an_offered_version_is_skipped() {
        assert!(skips_version(&Phase::Available));
        assert!(skips_version(&Phase::Failed));
        assert!(!skips_version(&Phase::Downloading));
        assert!(!skips_version(&Phase::RestartReady(PathBuf::new())));
        assert!(!skips_version(&Phase::DiskImageOpened));
    }

    #[test]
    fn a_skipped_version_is_not_announced_again() {
        let mut updates = Updates::default();
        updates.announce("1.5.1".into(), "url".into(), None, "1.5.1", false);
        assert!(updates.0.is_none());
        updates.announce("1.5.2".into(), "url".into(), None, "1.5.1", false);
        assert_eq!(updates.0.as_ref().unwrap().version, "1.5.2");
    }

    #[test]
    fn check_now_shows_a_skipped_or_closed_version() {
        let mut updates = Updates::default();
        updates.announce("1.5.1".into(), "url".into(), None, "1.5.1", true);
        assert_eq!(updates.0.as_ref().unwrap().version, "1.5.1");
        updates.0.as_mut().unwrap().phase = Phase::Dismissed;
        // The hourly check leaves a closed card closed for the session.
        updates.announce("1.5.1".into(), "url".into(), None, "", false);
        assert!(matches!(
            updates.0.as_ref().unwrap().phase,
            Phase::Dismissed
        ));
        updates.announce("1.5.1".into(), "url".into(), None, "", true);
        assert!(matches!(
            updates.0.as_ref().unwrap().phase,
            Phase::Available
        ));
    }

    #[test]
    fn a_running_install_is_not_replaced() {
        let mut updates = Updates::default();
        updates.announce("1.5.1".into(), "url".into(), None, "", false);
        updates.0.as_mut().unwrap().phase = Phase::Downloading;
        updates.announce("1.5.2".into(), "url".into(), None, "", false);
        assert_eq!(updates.0.as_ref().unwrap().version, "1.5.1");
    }
}
