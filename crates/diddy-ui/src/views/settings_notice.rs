//! The card that says when the settings on screen are not the ones on disk, or when Diddy goes on
//! without something else it had stored ([`lost_stores`]).

use diddy_core::settings_file::SettingsProblem;
use gpui::prelude::*;
use gpui::{App, Div, div, px};

use crate::components::{Button, h_flex, icon};
use crate::icons::Icon;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use crate::{lost_stores, settings};

/// What the card says and whether trying again can help.
#[derive(Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub retry: bool,
}

pub fn notice(problem: &SettingsProblem) -> Notice {
    match problem {
        SettingsProblem::NotSaved => Notice {
            text: diddy_i18n::t!(
                "Your settings could not be saved. The change only lasts until you close Diddy."
            )
            .to_owned(),
            retry: true,
        },
        SettingsProblem::Unreadable => Notice {
            text: diddy_i18n::t!(
                "Your settings could not be read, so the defaults are in use. Nothing is saved until the file can be read."
            )
            .to_owned(),
            retry: true,
        },
        SettingsProblem::Damaged { kept } => Notice {
            text: diddy_i18n::t!(
                "Your settings file is damaged, so the defaults are in use. Diddy kept a copy as {{path}}.",
                path = kept.display()
            )
            .to_owned(),
            retry: false,
        },
    }
}

/// Lies over everything, the settings included: that is where the choices are
/// made which it is about.
pub(super) fn render(cx: &App) -> Option<Div> {
    let (notice, dismiss): (_, fn(&mut App)) = match settings::problem(cx) {
        Some(problem) => (notice(&problem), settings::dismiss_problem),
        None => {
            let text = lost_stores::notice(cx)?;
            (Notice { text, retry: false }, lost_stores::dismiss)
        }
    };
    let theme = cx.theme();
    let card = h_flex()
        .occlude()
        .max_w(px(640.))
        .mx(px(16.))
        .p(px(12.))
        .gap(px(12.))
        .rounded(radius::ROW)
        .bg(theme.warning_container)
        .border_1()
        .border_color(theme.warning_line)
        .text_color(theme.warning_on_container)
        .text_size(fs(font_size::BODY))
        .shadow_lg()
        .child(icon(Icon::Warning, px(16.)))
        .child(div().flex_1().min_w_0().child(notice.text))
        .when(notice.retry, |el| {
            el.child(
                Button::new("settings-retry", diddy_i18n::t!("Try again"))
                    .on_click(|_, _, cx| settings::retry(cx)),
            )
        })
        .child(
            Button::new("settings-dismiss", diddy_i18n::t!("Dismiss"))
                .ghost()
                .on_click(move |_, _, cx| dismiss(cx)),
        );
    Some(
        div()
            .absolute()
            .bottom(super::phone::insets().bottom + px(16.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(card),
    )
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn only_what_can_work_out_offers_a_retry() {
        assert!(notice(&SettingsProblem::NotSaved).retry);
        assert!(notice(&SettingsProblem::Unreadable).retry);
        let damaged = notice(&SettingsProblem::Damaged {
            kept: PathBuf::from("settings.json.unreadable"),
        });
        assert!(!damaged.retry);
        assert!(damaged.text.ends_with("as settings.json.unreadable."));
    }
}
