//! The phone editor lives on the settings stack. Only the overview owns the
//! draft: leaving a field, the preview or a decoration picker keeps every edit.

use super::super::cells::End;
use super::super::phone::Ask;
use super::*;
use crate::components::{ContextMenu, status_icon};
use crate::decor_picker_model::choice_value;
use crate::native::{Haptic, haptic};
use crate::views::phone::glass;
use diddy_core::profile_decor::Slot as DecorSlot;

impl SettingsView {
    /// Back from the overview is the only way out of the editor. A cancelled
    /// swipe or returning from a detail must leave the draft alone.
    pub(in crate::views::settings) fn confirm_leaving_profile(
        &mut self,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.profile.saving || self.profile.importing.is_some() || self.profile.creating {
            return true;
        }
        if !self.profile.is_dirty(cx) {
            return false;
        }
        self.ask(
            Ask::new(diddy_i18n::t!("Discard"), |this, window, cx| {
                this.discard_profile(window, cx);
                this.leave_page(window, cx);
            })
            .title(diddy_i18n::t!("You have unsaved changes")),
            cx,
        );
        true
    }

    /// The action stays above the keyboard and never covers a field.
    pub(in crate::views::settings) fn profile_action(
        &self,
        screen: &Screen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if self.profile.saving || self.profile.importing.is_some() || self.profile.creating {
            return Some(Spinner::new().size(px(22.)).into_any_element());
        }
        if !matches!(self.profile.stored, Some(Ok(_))) {
            return None;
        }
        let save = self.profile.is_dirty(cx);
        if !save && screen == &Screen::ProfilePreview {
            return None;
        }
        let more = screen == &Screen::Profile;
        let (id, icon, label) = if save {
            ("profile-save", Icon::Check, diddy_i18n::t!("Save"))
        } else if more {
            ("profile-more", Icon::HorizontalDots, diddy_i18n::t!("More"))
        } else {
            ("profile-preview", Icon::Eye, diddy_i18n::t!("Preview"))
        };
        let open = window.use_keyed_state(ElementId::Name(id.into()), cx, |_, _| false);
        let menu = (*open.read(cx) && more && !save).then(|| self.transfer_menu(open.clone(), cx));
        let this = cx.weak_entity();
        let press = move |window: &mut Window, cx: &mut App| {
            this.update(cx, |this, cx| {
                if save {
                    this.focus.focus(window, cx);
                    this.save_profile(window, cx);
                } else if more {
                    this.focus.focus(window, cx);
                    open.update(cx, |open, cx| {
                        *open = true;
                        cx.notify();
                    });
                } else {
                    this.push(Screen::ProfilePreview, window, cx);
                }
            })
            .ok();
        };
        let mut button = glass::Button::new(id, icon, label);
        let tint = save.then_some(cx.theme().link);
        button.tint = tint;
        let button = button.render(window, cx, press.clone()).unwrap_or_else(|| {
            IconButton::new(id, icon, label)
                .tint(tint)
                .on_click(move |_, window, cx| press(window, cx))
                .into_any_element()
        });
        Some(h_flex().child(button).children(menu).into_any_element())
    }

    fn transfer_menu(&self, open: Entity<bool>, cx: &Context<Self>) -> ContextMenu {
        let menu = ContextMenu::new(Default::default(), move |_, cx| {
            open.update(cx, |open, cx| {
                *open = false;
                cx.notify();
            });
        })
        .item_with_icon(
            diddy_i18n::t!("Export"),
            Icon::ArrowTop,
            cx.listener(|this, _, window, cx| this.export_profile_file(window, cx)),
        )
        .item_with_icon(
            diddy_i18n::t!("Import"),
            Icon::Download,
            cx.listener(|this, _, window, cx| this.import_profile_file(window, cx)),
        );
        if self.profile.form(cx).is_default() {
            return menu;
        }
        menu.separator()
            .item(
                diddy_i18n::t!("Reset to Default"),
                None,
                false,
                cx.listener(|this, _, window, cx| this.reset_profile(window, cx)),
            )
            .danger()
    }

    pub(super) fn phone_profile(
        &mut self,
        screen: &Screen,
        stored: &UserProfile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut parts = Vec::new();
        if let Some(error) = &self.profile.error {
            parts.push(kit::error_line(cx, error.clone()));
        }
        if let Some(notice) = &self.profile.notice {
            parts.push(kit::hint(cx, notice.clone()));
        }
        let width = f32::from(crate::views::phone::width(window)) - 2. * cells::MARGIN;
        match screen {
            Screen::Profile => {
                let form = self.profile.form(cx);
                let profile = preview_profile(stored, &form);
                parts.push(self.profile_overview(&profile, cx));
                for (group, tabs) in EditorTab::PHONE_GROUPS.into_iter().enumerate() {
                    let mut fields = Cells::new();
                    if group == 0 {
                        let theme = cx.theme();
                        let count = if self.profile.bio.read(cx).value().is_empty() {
                            End::Nothing
                        } else {
                            End::Own(counter(bio_count(self.profile.bio.read(cx).value()), theme))
                        };
                        fields = fields
                            .cell(cells::field(
                                "profile-bio",
                                Some(diddy_i18n::t!("Bio").into()),
                                self.profile.bio.clone(),
                                count,
                                theme,
                            ))
                            .cell(cells::field(
                                "profile-pronouns",
                                None,
                                self.profile.pronouns.clone(),
                                End::Nothing,
                                theme,
                            ));
                    }
                    let rows = tabs.iter().copied().enumerate().map(|(index, tab)| {
                        let value = match tab {
                            EditorTab::Status => STATUS_OPTIONS
                                .iter()
                                .find(|o| o.presence == self.profile.presence)
                                .map(|option| diddy_i18n::text(option.label).into()),
                            EditorTab::Layout => {
                                Some(layout_info(self.profile.layout.layout).0.into())
                            }
                            _ => None,
                        };
                        Cell::new(
                            (
                                if group == 0 {
                                    "profile-person"
                                } else {
                                    "profile-card"
                                },
                                index,
                            ),
                            tab.phone_title(),
                        )
                        .value(value)
                        .end(End::Chevron)
                        .on_press(cx.listener(
                            move |this, _, window, cx| {
                                this.push(Screen::ProfileEdit(tab), window, cx)
                            },
                        ))
                    });
                    parts.extend(fields.cells(rows).draw(window, cx));
                }
            }
            Screen::ProfilePreview => {
                let (card, tick) = self.preview_panel(stored, true, Some(width), cx);
                self.schedule_preview_effect(tick, cx);
                parts.push(card);
            }
            Screen::ProfileEdit(EditorTab::Avatar) => {
                parts.extend(self.decor_settings(window, cx));
            }
            Screen::ProfileEdit(EditorTab::Status) => {
                parts.extend(self.status_settings(window, cx));
            }
            Screen::ProfileEdit(tab) => {
                if *tab == EditorTab::Privacy {
                    match self.profile.data_room.clone() {
                        Some(Some(room)) => parts.push(self.share_line(room, cx)),
                        Some(None) => parts.push(self.share_setup(true, cx)),
                        None => {}
                    }
                }
                parts.extend(self.tab_cards(*tab, stored, true, window, cx));
            }
            Screen::ProfileDecor(slot) => parts.push(self.decor_card(*slot, true, cx)),
            _ => {}
        }
        parts
    }

    /// The editable name, photo and preview share the top of the form.
    fn profile_overview(&self, profile: &UserProfile, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let (avatar, has_picture) = self.avatar_picture(profile, 60.);
        let picture = div()
            .id("edit-avatar")
            .relative()
            .flex_none()
            .child(avatar)
            .child(
                h_flex()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .size(px(22.))
                    .rounded_full()
                    .border_2()
                    .border_color(theme.window)
                    .bg(theme.primary)
                    .justify_center()
                    .child(icon(Icon::Pencil, px(12.)).color(theme.primary_foreground)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.focus.focus(window, cx);
                if has_picture {
                    this.profile.picture_menu = true;
                    cx.notify();
                } else {
                    this.pick_picture(Slot::Avatar, cx);
                }
            }));
        let menu = self.profile.picture_menu.then(|| {
            let this = cx.weak_entity();
            ContextMenu::new(Default::default(), move |_, cx| {
                this.update(cx, |this, cx| {
                    this.profile.picture_menu = false;
                    cx.notify();
                })
                .ok();
            })
            .item_with_icon(
                diddy_i18n::t!("Change picture…"),
                Icon::Photo,
                cx.listener(|this, _, _, cx| this.pick_picture(Slot::Avatar, cx)),
            )
            .item_with_icon(
                diddy_i18n::t!("Remove"),
                Icon::Delete,
                cx.listener(|this, _, _, cx| {
                    this.profile.avatar = Picture::Remove;
                    this.profile.error = None;
                    cx.notify();
                }),
            )
            .danger()
        });
        let name = &self.profile.name;
        let identity = v_flex()
            .flex_1()
            .min_w_0()
            .child(
                h_flex()
                    .relative()
                    .h(px(44.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(cells::field_place(name))
                    .child(name.clone()),
            )
            .child(
                div()
                    .mt(px(6.))
                    .truncate()
                    .text_size(pt(13.))
                    .line_height(pt(18.))
                    .text_color(theme.muted_foreground)
                    .child(profile.user_id.clone()),
            );
        h_flex()
            .w_full()
            .gap(px(14.))
            .px(px(4.))
            .pb(px(6.))
            .child(picture)
            .child(identity)
            .child(
                IconButton::new("preview-card", Icon::Eye, diddy_i18n::t!("Preview"))
                    .tint(Some(theme.link))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.push(Screen::ProfilePreview, window, cx)
                    })),
            )
            .children(menu)
            .into_any_element()
    }

    fn decor_settings(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut parts = Vec::new();
        let decor = DecorSlot::ALL.into_iter().enumerate().map(|(index, slot)| {
            let page = Screen::ProfileDecor(slot);
            Cell::new(("profile-decor", index), page.title())
                .value(Some(choice_value(&self.profile.decor, slot).into()))
                .end(End::Chevron)
                .on_press(
                    cx.listener(move |this, _, window, cx| this.push(page.clone(), window, cx)),
                )
        });
        parts.extend(Cells::new().cells(decor).draw(window, cx));
        parts
    }

    fn status_settings(&self, window: &Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = STATUS_OPTIONS.iter().enumerate().map(|(index, option)| {
            let presence = option.presence;
            Cell::new(("profile-status", index), diddy_i18n::text(option.label))
                .picture(status_icon(presence, px(16.)), 20.)
                .end(End::Check(presence == self.profile.presence))
                .on_press(cx.listener(move |this, _, _, cx| {
                    if !this.profile.saving && this.profile.presence != presence {
                        haptic(Haptic::Selection, cx);
                        this.profile.presence = presence;
                        this.profile.error = None;
                        cx.notify();
                    }
                }))
        });
        let message = Cells::titled(diddy_i18n::t!("Status message"))
            .cell(cells::field(
                "profile-message",
                None,
                self.profile.status.clone(),
                End::Nothing,
                cx.theme(),
            ))
            .note(diddy_i18n::t!("Leave blank to clear."));
        Cells::new()
            .cells(rows)
            .draw(window, cx)
            .into_iter()
            .chain(message.draw(window, cx))
            .collect()
    }
}
