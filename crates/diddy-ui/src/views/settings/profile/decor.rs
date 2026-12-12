//! The nameplate, profile effect and profile frame cards of the Avatar tab:
//! the built-ins as previews to pick from, and an import of an own ZIP pack
//! or picture. The choice goes into the editor's form, so the preview column
//! and the save bar follow it like any other field. The wording is in
//! `decor_picker_model`, the rules of what is kept in `Decorations`.

use diddy_core::profile_decor::{
    Nameplate, ProfileEffect, ProfileFrame, Slot as DecorSlot, parse_effect, parse_frame,
    parse_nameplate, resolve_nameplate,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, FontWeight, PathPromptOptions, SharedString, Window, div,
    px,
};
use serde_json::json;

use super::super::kit::{self, Tone, button, disabled_button, fs};
use super::{SettingsView, heading, panel};
use crate::components::{h_flex, v_flex};
use crate::decor_picker_model::{can_clear, choice_line, import_failure, picker_copy};
use crate::icons::Icon;
use crate::theme::ActiveTheme as _;
use crate::views::profile_decor::{effect_overlay, framed, nameplate_backdrop};

/// Size of the previews in the grids.
const PLATE_SIZE: (f32, f32) = (132., 40.);
const EFFECT_WIDTH: f32 = 64.;
const FRAME_CARD: (f32, f32) = (56., 72.);

impl SettingsView {
    /// The three cards, in the previous client's order.
    pub(super) fn decor_cards(&self, compact: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        [
            (DecorSlot::Nameplate, Icon::Bookmark),
            (DecorSlot::Effect, Icon::Star),
            (DecorSlot::Frame, Icon::Photo),
        ]
        .into_iter()
        .map(|(slot, glyph)| self.decor_card(slot, glyph, compact, cx))
        .collect()
    }

    fn decor_card(
        &self,
        slot: DecorSlot,
        glyph: Icon,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let copy = picker_copy(slot);
        let theme = cx.theme().clone();
        let selected = self.profile.decor.selected(slot).map(str::to_owned);
        let mut grid = h_flex().flex_wrap().gap(px(8.)).items_start();
        grid = grid.child(swatch(
            cx,
            (slot_id(slot, "none"), 0usize),
            selected.is_none(),
            "None",
            div()
                .w(px(swatch_size(slot).0))
                .h(px(swatch_size(slot).1))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(8.))
                .bg(theme.secondary)
                .text_size(fs(12.))
                .text_color(theme.muted_foreground)
                .child("None")
                .into_any_element(),
            cx.listener(move |this, _, _, cx| this.choose_decoration(slot, None, cx)),
        ));
        for (index, (id, label)) in slot.presets().into_iter().enumerate() {
            let preview = preset_preview(slot, id, cx);
            grid = grid.child(swatch(
                cx,
                (slot_id(slot, "preset"), index),
                selected.as_deref() == Some(id),
                label,
                preview,
                cx.listener(move |this, _, _, cx| this.choose_decoration(slot, Some(id), cx)),
            ));
        }
        let importing = self.profile.importing == Some(slot);
        let import = if importing {
            disabled_button(
                cx,
                (slot_id(slot, "import"), 0usize),
                "Importing…",
                Tone::Secondary,
            )
        } else {
            button(
                cx,
                (slot_id(slot, "import"), 0usize),
                "Import…",
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| this.import_decoration(slot, cx)),
            )
        };
        let clear = can_clear(&self.profile.decor, slot).then(|| {
            button(
                cx,
                (slot_id(slot, "clear"), 0usize),
                "Remove",
                Tone::Quiet,
                cx.listener(move |this, _, _, cx| this.choose_decoration(slot, None, cx)),
            )
        });
        panel(cx, compact)
            .child(heading(cx, glyph, copy.title, copy.description))
            .child(grid)
            .child(
                h_flex()
                    .w_full()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(fs(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(SharedString::from(choice_line(&self.profile.decor, slot))),
                    )
                    .child(import)
                    .children(clear),
            )
            .child(kit::hint(cx, copy.import_hint))
            .into_any_element()
    }

    fn choose_decoration(&mut self, slot: DecorSlot, preset: Option<&str>, cx: &mut Context<Self>) {
        self.profile.decor.select(slot, preset);
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
    }

    /// Asks for a file, has the core check and upload it, and puts the
    /// result into the form. Nothing is saved until the profile is.
    fn import_decoration(&mut self, slot: DecorSlot, cx: &mut Context<Self>) {
        if self.profile.importing.is_some() {
            return;
        }
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Import".into()),
        });
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error =
                            Some(format!("Could not open the file dialog: {err:#}").into());
                        cx.notify();
                    })
                    .ok();
                    return;
                }
                Err(_) => None,
            };
            let Some(path) = path else {
                return;
            };
            this.update(cx, |this, cx| {
                this.profile.importing = Some(slot);
                this.profile.error = None;
                this.profile.notice = None;
                cx.notify();
            })
            .ok();
            let result = core.upload_decoration(slot, path).await;
            this.update(cx, |this, cx| {
                this.profile.importing = None;
                match result {
                    Ok(value) => this.profile.decor.set_uploaded(slot, value),
                    Err(err) => {
                        this.profile.error = Some(import_failure(slot, &format!("{err:#}")).into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

fn slot_id(slot: DecorSlot, part: &'static str) -> SharedString {
    format!("decor-{}-{part}", slot.key()).into()
}

fn swatch_size(slot: DecorSlot) -> (f32, f32) {
    match slot {
        DecorSlot::Nameplate => PLATE_SIZE,
        DecorSlot::Effect => (EFFECT_WIDTH, EFFECT_WIDTH * 880. / 450.),
        DecorSlot::Frame => (FRAME_CARD.0 + 16., FRAME_CARD.1 + 16.),
    }
}

/// One choice: its preview in a box that gets the accent ring when chosen,
/// and its name under it.
fn swatch(
    cx: &App,
    id: (SharedString, usize),
    chosen: bool,
    label: &str,
    preview: AnyElement,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let ring = if chosen { theme.primary } else { theme.border };
    v_flex()
        .id(ElementId::from(id))
        .gap(px(4.))
        .items_center()
        .cursor_pointer()
        .child(
            div()
                .p(px(2.))
                .rounded(px(10.))
                .border_2()
                .border_color(ring)
                .child(preview),
        )
        .child(
            div()
                .text_size(fs(12.))
                .when(chosen, |el| el.font_weight(FontWeight::SEMIBOLD))
                .child(SharedString::from(label.to_owned())),
        )
        .on_click(on_click)
}

/// The built-in drawn small, by the code that draws it on the card.
fn preset_preview(slot: DecorSlot, id: &str, cx: &mut Context<SettingsView>) -> AnyElement {
    let theme = cx.theme().clone();
    let raw = json!({ "preset": id });
    let (width, height) = swatch_size(slot);
    match slot {
        DecorSlot::Nameplate => {
            let layers = parse_nameplate(&raw)
                .as_ref()
                .and_then(|plate: &Nameplate| resolve_nameplate(plate, false));
            div()
                .relative()
                .w(px(width))
                .h(px(height))
                .rounded(px(8.))
                .overflow_hidden()
                .bg(theme.card)
                .children(layers.map(|layers| nameplate_backdrop(&layers, theme.card, px(8.), cx)))
                .into_any_element()
        }
        DecorSlot::Effect => {
            let overlay = parse_effect(&raw)
                .as_ref()
                .map(|effect: &ProfileEffect| effect_overlay(effect, width, 0., cx).element);
            div()
                .relative()
                .w(px(width))
                .h(px(height))
                .rounded(px(8.))
                .overflow_hidden()
                .bg(theme.secondary)
                .children(overlay)
                .into_any_element()
        }
        DecorSlot::Frame => {
            let card = div()
                .w(px(FRAME_CARD.0))
                .h(px(FRAME_CARD.1))
                .rounded(px(8.))
                .bg(theme.secondary)
                .into_any_element();
            match parse_frame(&raw) {
                Some(ref frame @ ProfileFrame::Preset(_)) => {
                    let framed = framed(card, frame, FRAME_CARD.0, cx);
                    div()
                        .w(px(width))
                        .h(px(height))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(framed)
                        .into_any_element()
                }
                _ => card,
            }
        }
    }
}
