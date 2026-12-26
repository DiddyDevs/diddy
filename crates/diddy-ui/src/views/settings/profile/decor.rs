//! The nameplate, profile effect and profile frame cards of the Avatar tab:
//! the built-ins as previews to pick from, and an import of an own ZIP pack
//! or picture, for the nameplate also a video. The choice goes into the editor's form, so the preview column
//! and the save bar follow it like any other field. The wording is in
//! `decor_picker_model`, the rules of what is kept in `Decorations`.

use diddy_core::profile_decor::{
    Nameplate, NameplateEdit, NameplateFit, ProfileEffect, ProfileFrame, Slot as DecorSlot,
    parse_effect, parse_frame, parse_nameplate, resolve_nameplate,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, CursorStyle, ElementId, Entity, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, PathPromptOptions, Pixels, Point, SharedString, TouchPhase,
    Window, canvas, div, px,
};
use serde_json::json;

use super::super::kit::{self, Tone, button, disabled_button, fs};
use super::{SettingsView, colour_input, field_row, heading, input, panel};
use crate::components::finger::follow_finger;
use crate::components::{InputEvent, TextInput, h_flex, v_flex};
use crate::decor_picker_model::{
    PLATE_COLOR_FALLBACK, can_clear, choice_line, import_failure, import_notice, picker_copy,
    plate_color_change,
};
use crate::icons::Icon;
use crate::image_pos_model::{DEFAULT_POS, dragged, zoom_by, zoom_label};
use crate::images;
use crate::profile_model::parse_color;
use crate::theme::ActiveTheme as _;
use crate::views::positioned_image::{natural_size, positioned_image};
use crate::views::profile_decor::{effect_overlay, framed, nameplate_backdrop};

const POSITION_EDITOR: (f32, f32) = (420., 60.);
const POSITION_EDITOR_COMPACT: (f32, f32) = (280., 40.);

/// The hex field of the nameplate's colour (#599): a typed colour is set at
/// once, an empty field clears it.
pub(super) fn plate_color_input(
    window: &mut Window,
    cx: &mut Context<SettingsView>,
) -> Entity<TextInput> {
    let field = input(PLATE_COLOR_FALLBACK, window, cx);
    cx.subscribe(&field, |this, field, event: &InputEvent, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        if let Some(color) = plate_color_change(field.read(cx).value()) {
            this.profile
                .decor
                .edit_nameplate(NameplateEdit::Color(color));
            cx.notify();
        }
    })
    .detach();
    field
}

/// Size of the previews in the grids.
const PLATE_SIZE: (f32, f32) = (132., 40.);
const EFFECT_WIDTH: f32 = 64.;
const FRAME_CARD: (f32, f32) = (56., 72.);

impl SettingsView {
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
        let selected = if slot == DecorSlot::Nameplate {
            // The gradient grid: a colour or picture without a preset is "None".
            self.profile
                .decor
                .nameplate()
                .and_then(|plate| plate.preset)
                .map(|preset| preset.id.to_owned())
        } else {
            self.profile.decor.selected(slot).map(str::to_owned)
        };
        let mut grid = h_flex().flex_wrap().gap(px(8.)).items_start();
        grid = grid.child(swatch(
            cx,
            (slot_id(slot, "none"), 0usize),
            selected.is_none(),
            diddy_i18n::t!("None"),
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
                .child(diddy_i18n::t!("None"))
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
                diddy_i18n::t!("Importing…"),
                Tone::Secondary,
            )
        } else {
            button(
                cx,
                (slot_id(slot, "import"), 0usize),
                diddy_i18n::t!("Import…"),
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| this.import_decoration(slot, cx)),
            )
        };
        let clear = can_clear(&self.profile.decor, slot).then(|| {
            button(
                cx,
                (slot_id(slot, "clear"), 0usize),
                diddy_i18n::t!("Remove"),
                Tone::Quiet,
                cx.listener(move |this, _, window, cx| this.clear_decoration(slot, window, cx)),
            )
        });
        let plate = slot == DecorSlot::Nameplate;
        panel(cx, compact)
            .child(heading(cx, glyph, copy.title, copy.description))
            .children(plate.then(|| self.nameplate_style(compact, cx)))
            .child(grid)
            .children(plate.then(|| self.nameplate_fill(compact, cx)))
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
            .children(
                plate
                    .then(|| self.nameplate_position(compact, cx))
                    .flatten(),
            )
            .into_any_element()
    }

    /// "Style": fading in from the right, or over the whole row.
    fn nameplate_style(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.weak_entity();
        let fit = self.profile.decor.nameplate_fit();
        let control = kit::segmented(
            cx,
            "nameplate-fit",
            &[diddy_i18n::t!("Fade in"), diddy_i18n::t!("Whole row")],
            usize::from(fit == NameplateFit::Full),
            move |index, _, cx| {
                let fit = if index == 1 {
                    NameplateFit::Full
                } else {
                    NameplateFit::Fade
                };
                view.update(cx, |this, cx| {
                    this.edit_nameplate(NameplateEdit::Fit(fit), cx)
                })
                .ok();
            },
        );
        field_row(cx, diddy_i18n::t!("Style"), None, control, compact)
    }

    fn nameplate_fill(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let plate = self.profile.decor.nameplate();
        let view = cx.weak_entity();
        if let Some(plate) = plate.as_ref().filter(|plate| plate.preset.is_some()) {
            let control = kit::switch(cx, "nameplate-flow", plate.flow, move |on, _, cx| {
                view.update(cx, |this, cx| {
                    this.edit_nameplate(NameplateEdit::Flow(on), cx)
                })
                .ok();
            });
            return field_row(
                cx,
                diddy_i18n::t!("Flowing"),
                Some(diddy_i18n::t!(
                    "The gradient slowly moves, where animations are on."
                )),
                control,
                compact,
            );
        }
        let has_color = plate.as_ref().is_some_and(|plate| plate.color.is_some());
        let clear = has_color.then(|| {
            button(
                cx,
                ("nameplate-color-clear", 0usize),
                diddy_i18n::t!("Clear"),
                Tone::Quiet,
                cx.listener(|this, _, window, cx| {
                    this.profile
                        .plate_color
                        .update(cx, |input, cx| input.set_value("", window, cx));
                    this.edit_nameplate(NameplateEdit::Color(None), cx);
                }),
            )
        });
        let control = h_flex()
            .w_full()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(colour_input(
                cx,
                self.profile.plate_color.clone(),
                parse_color(PLATE_COLOR_FALLBACK),
            )))
            .children(clear)
            .into_any_element();
        field_row(
            cx,
            diddy_i18n::t!("Colour"),
            Some(diddy_i18n::t!(
                "Hex, like #7aa2f7. Shown when no gradient is picked."
            )),
            control,
            compact,
        )
    }

    /// Moves the picture along with what drags it, if anything does.
    fn drag_plate(
        &mut self,
        at: Point<Pixels>,
        size: (f32, f32),
        natural: (f32, f32),
        cx: &mut Context<Self>,
    ) {
        let Some((start, from)) = self.profile.plate_drag else {
            return;
        };
        let delta = at - start;
        let moved = (f32::from(delta.x), f32::from(delta.y));
        let pos = dragged(from, moved, size, natural);
        self.edit_nameplate(NameplateEdit::ImagePos(Some(pos)), cx);
    }

    fn nameplate_position(&self, compact: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plate = self.profile.decor.nameplate()?;
        let mxc = plate.image_mxc.clone()?;
        let picture = images::banner(&mxc, Some(cx.entity_id()), cx)?;
        let natural = natural_size(&picture);
        let size = if compact {
            POSITION_EDITOR_COMPACT
        } else {
            POSITION_EDITOR
        };
        let theme = cx.theme().clone();
        let pos = plate.image_pos;
        let current = pos.unwrap_or(DEFAULT_POS);
        let this = cx.weak_entity();
        let fingers = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                follow_finger("nameplate", bounds, window, move |phase, at, _, cx| {
                    this.update(cx, |this, cx| {
                        if phase == TouchPhase::Started {
                            this.profile.plate_drag = Some((at, current));
                        }
                        this.drag_plate(at, size, natural, cx);
                        if matches!(phase, TouchPhase::Ended | TouchPhase::Cancelled) {
                            this.profile.plate_drag = None;
                        }
                    })
                    .ok();
                });
            },
        );
        let frame = div()
            .id("nameplate-position")
            .relative()
            .flex_none()
            .w(px(size.0))
            .h(px(size.1))
            .rounded(px(8.))
            .overflow_hidden()
            .border_1()
            .border_color(theme.border)
            .cursor(CursorStyle::OpenHand)
            .child(positioned_image(picture, Some(current), px(0.)))
            .child(fingers.absolute().size_full())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.profile.plate_drag = Some((event.position, current));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.pressed_button != Some(MouseButton::Left) {
                    this.profile.plate_drag = None;
                }
                this.drag_plate(event.position, size, natural, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.profile.plate_drag = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.profile.plate_drag = None),
            );
        let zoom = |steps: f64, label: &'static str, id: usize, cx: &mut Context<Self>| {
            button(
                cx,
                ("nameplate-zoom", id),
                label,
                Tone::Secondary,
                cx.listener(move |this, _, _, cx| {
                    let pos = zoom_by(current, steps);
                    this.edit_nameplate(NameplateEdit::ImagePos(Some(pos)), cx);
                }),
            )
        };
        let reset = if pos.is_some() {
            button(
                cx,
                ("nameplate-position-reset", 0usize),
                diddy_i18n::t!("Reset"),
                Tone::Quiet,
                cx.listener(|this, _, _, cx| {
                    this.edit_nameplate(NameplateEdit::ImagePos(None), cx)
                }),
            )
        } else {
            disabled_button(
                cx,
                ("nameplate-position-reset", 0usize),
                diddy_i18n::t!("Reset"),
                Tone::Quiet,
            )
        };
        let controls = h_flex()
            .gap(px(8.))
            .items_center()
            .child(div().text_size(fs(13.)).child(diddy_i18n::t!("Zoom")))
            .child(zoom(-1., "−", 0, cx))
            .child(
                div()
                    .min_w(px(36.))
                    .text_size(fs(13.))
                    .child(SharedString::from(zoom_label(pos))),
            )
            .child(zoom(1., "+", 1, cx))
            .child(reset);
        Some(
            v_flex()
                .gap(px(8.))
                .child(
                    div()
                        .text_size(fs(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(diddy_i18n::t!("Visible part")),
                )
                .child(kit::hint(
                    cx,
                    diddy_i18n::t!("Drag the picture to choose the visible part."),
                ))
                .child(frame)
                .child(controls)
                .into_any_element(),
        )
    }

    fn edit_nameplate(&mut self, edit: NameplateEdit, cx: &mut Context<Self>) {
        self.profile.decor.edit_nameplate(edit);
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
    }

    /// "Remove": the whole decoration goes.
    fn clear_decoration(&mut self, slot: DecorSlot, window: &mut Window, cx: &mut Context<Self>) {
        self.profile.decor.clear(slot);
        if slot == DecorSlot::Nameplate {
            self.profile.plate_drag = None;
            self.profile
                .plate_color
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.profile.error = None;
        self.profile.notice = None;
        cx.notify();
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
        let picked = crate::choose_files(
            cx,
            PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(diddy_i18n::t!("Import").into()),
            },
        );
        let core = self.state.read(cx).core().clone();
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.profile.error = Some(
                            diddy_i18n::t!(
                                "Could not open the file dialog: {{error}}",
                                error = format!("{:#}", err)
                            )
                            .into(),
                        );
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
                    Ok(imported) => {
                        let decor = &mut this.profile.decor;
                        decor.set_uploaded(slot, imported.value);
                        this.profile.notice = import_notice(imported.webm, decor).map(Into::into);
                    }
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
                .children(layers.map(|layers| {
                    nameplate_backdrop(&layers, theme.card, px(8.), cx.entity_id(), cx)
                }))
                .into_any_element()
        }
        DecorSlot::Effect => {
            let overlay = parse_effect(&raw).as_ref().map(|effect: &ProfileEffect| {
                effect_overlay(effect, width, 0., cx.entity_id(), cx).element
            });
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
                    let framed = framed(card, frame, FRAME_CARD.0, cx.entity_id(), cx);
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
