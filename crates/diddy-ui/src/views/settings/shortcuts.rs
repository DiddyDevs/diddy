//! Settings → Keyboard Shortcuts: every key, by what it is for. Nothing is changed here.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context};

use super::SettingsView;
use super::kit::{card, row, section};
use crate::components::kbd;
use crate::settings as prefs;
use crate::shortcuts_model::{self, SHORTCUTS, Section};
use crate::theme::ActiveTheme as _;

impl SettingsView {
    pub(super) fn shortcuts_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let plain_sends = prefs::get(cx).enter_sends(false);
        let app: &App = cx;
        Section::ALL
            .into_iter()
            .filter_map(|wanted| {
                let rows: Vec<AnyElement> = SHORTCUTS
                    .iter()
                    .filter(|shortcut| shortcut.section == wanted)
                    .filter_map(|shortcut| {
                        let keys = shortcuts_model::label(&keymap, shortcut.keys, plain_sends)?;
                        Some(row(
                            app,
                            diddy_i18n::text(shortcut.title),
                            None,
                            Some(kbd(keys, &theme).into_any_element()),
                        ))
                    })
                    .collect();
                (!rows.is_empty())
                    .then(|| section(diddy_i18n::text(wanted.title_key()), vec![card(app, rows)]))
            })
            .collect()
    }
}
