//! The "Edit profile" dialog: display name, name colour, avatar, banner and
//! bio. It saves only after the stored profile was read completely, so parts it
//! cannot edit survive.

use std::sync::Arc;

use diddy_core::{DiddyProfile, ImageUpload, UserProfile};
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, EventEmitter, FocusHandle, Focusable, FontWeight, Image,
    ImageSource, KeyDownEvent, ObjectFit, PathPromptOptions, SharedString, Window, div, img, px,
};

use crate::components::{Avatar, Button, InputEvent, Modal, Spinner, TextInput, h_flex, v_flex};
use crate::images;
use crate::profile_model::{
    BannerEdit, COLOR_PRESETS, ProfileForm, name_color, parse_color, profile_update, read_picture,
};
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme};

/// Longest bio the profile format keeps.
const MAX_BIO_CHARS: usize = 160;

pub enum EditProfileEvent {
    Close,
}

enum Stored {
    Loading,
    Failed(SharedString),
    Ready(Box<UserProfile>),
}

/// A picture the user chose, not uploaded yet.
struct Picked {
    upload: ImageUpload,
    preview: Arc<Image>,
}

#[derive(Default)]
enum BannerChoice {
    #[default]
    Keep,
    Remove,
    Replace(Picked),
}

#[derive(Clone, Copy)]
enum Slot {
    Avatar,
    Banner,
}

pub struct EditProfile {
    state: Entity<AppState>,
    focus: FocusHandle,
    stored: Stored,
    name: Entity<TextInput>,
    color: Entity<TextInput>,
    bio: Entity<TextInput>,
    avatar: Option<Picked>,
    banner: BannerChoice,
    saving: bool,
    error: Option<SharedString>,
    /// Saved, but with something the user should know before closing.
    notice: Option<SharedString>,
}

impl EventEmitter<EditProfileEvent> for EditProfile {}

impl EditProfile {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        let name = cx.new(|cx| TextInput::new(window, cx).placeholder("Display name"));
        let color = cx.new(|cx| TextInput::new(window, cx).placeholder("Automatic, or #rrggbb"));
        let bio = cx.new(|cx| TextInput::new(window, cx).placeholder("A few words about you"));
        for input in [&name, &color, &bio] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.save(cx),
                // The preview and the character count follow the typing.
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            })
            .detach();
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let mut this = Self {
            state,
            focus,
            stored: Stored::Loading,
            name,
            color,
            bio,
            avatar: None,
            banner: BannerChoice::Keep,
            saving: false,
            error: None,
            notice: None,
        };
        this.load(window, cx);
        this
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.stored = Stored::Loading;
        cx.notify();
        let request = self.state.read(cx).core().load_own_profile();
        cx.spawn_in(window, async move |this, cx| {
            let result = request.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(profile) => this.fill(profile, window, cx),
                    Err(err) => this.stored = Stored::Failed(format!("{err:#}").into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn fill(&mut self, profile: UserProfile, window: &mut Window, cx: &mut Context<Self>) {
        let form = ProfileForm::from_profile(&profile);
        for (input, value) in [
            (&self.name, form.name),
            (&self.color, form.color),
            (&self.bio, form.bio),
        ] {
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.name.focus_handle(cx).focus(window, cx);
        self.stored = Stored::Ready(Box::new(profile));
    }

    fn form(&self, cx: &Context<Self>) -> ProfileForm {
        ProfileForm {
            name: self.name.read(cx).value().to_owned(),
            color: self.color.read(cx).value().to_owned(),
            bio: self.bio.read(cx).value().to_owned(),
            avatar: self.avatar.as_ref().map(|p| p.upload.clone()),
            banner: match &self.banner {
                BannerChoice::Keep => BannerEdit::Keep,
                BannerChoice::Remove => BannerEdit::Remove,
                BannerChoice::Replace(picked) => BannerEdit::Replace(picked.upload.clone()),
            },
        }
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        // Closing mid-save would hide a failure.
        if !self.saving {
            cx.emit(EditProfileEvent::Close);
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Stored::Ready(stored) = &self.stored else {
            return;
        };
        if self.saving || self.notice.is_some() {
            return;
        }
        let presence = self.state.read(cx).own_presence.presence;
        let update = match profile_update(stored, &self.form(cx), presence) {
            Ok(Some(update)) => update,
            Ok(None) => return self.close(cx),
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        let own_id = stored.user_id.clone();
        // Name and avatar are visible to everyone; the rest needs a room.
        let has_extras = update.diddy.is_some();
        self.saving = true;
        self.error = None;
        cx.notify();
        let request = self.state.read(cx).core().update_own_profile(update);
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(outcome) if has_extras && outcome.shared_rooms == 0 => {
                        this.notice = Some(
                            "Saved to your account. Others will see your colour, banner and bio \
                             once you are in a Diddy Options room."
                                .into(),
                        );
                    }
                    Ok(_) => cx.emit(EditProfileEvent::Close),
                    Err(err) => {
                        this.error = Some(format!("{err:#}").into());
                        // Part of the change may have gone through.
                        this.state
                            .update(cx, |state, cx| state.request_profile(own_id, true, cx));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Opens the system file dialog for the avatar or the banner.
    fn pick(&mut self, slot: Slot, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose picture".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match picked.await {
                Ok(Ok(paths)) => paths.and_then(|paths| paths.into_iter().next()),
                Ok(Err(err)) => {
                    this.update(cx, |this, cx| {
                        this.error =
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
            let read = cx
                .background_spawn(async move { read_picture(&path) })
                .await;
            this.update(cx, |this, cx| {
                match read.and_then(picked_picture) {
                    Ok(picked) => {
                        this.error = None;
                        match slot {
                            Slot::Avatar => this.avatar = Some(picked),
                            Slot::Banner => this.banner = BannerChoice::Replace(picked),
                        }
                    }
                    Err(message) => this.error = Some(message.into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_form(
        &self,
        stored: &UserProfile,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = self.name.read(cx).value().trim().to_owned();
        let shown_name = if name.is_empty() {
            stored.name().to_owned()
        } else {
            name
        };
        let chosen = self.color.read(cx).value().trim().to_owned();
        let mut diddy = DiddyProfile::default();
        diddy.set_name_color(Some(&chosen));
        let preview = UserProfile {
            diddy: Some(diddy),
            ..UserProfile::default()
        };
        let preview_color = name_color(&stored.user_id, Some(&preview), theme);
        let bio_chars = self.bio.read(cx).value().trim().chars().count();

        let swatches = COLOR_PRESETS.iter().enumerate().map(|(ix, preset)| {
            let selected = chosen.eq_ignore_ascii_case(preset);
            div()
                .id(ElementId::named_usize("color-preset", ix))
                .size(px(22.))
                .rounded_full()
                .cursor_pointer()
                .border_2()
                .border_color(if selected {
                    theme.foreground
                } else {
                    gpui::transparent_black()
                })
                .bg(parse_color(preset).unwrap_or(theme.primary))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.set_color(preset, window, cx);
                }))
        });
        let swatches: Vec<_> = swatches.collect();

        let avatar = match &self.avatar {
            Some(picked) => img(ImageSource::from(picked.preview.clone()))
                .size(px(48.))
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => Avatar::new(shown_name.clone())
                .image(stored.avatar_url.clone())
                .size(px(48.))
                .into_any_element(),
        };
        let banner_picture = match &self.banner {
            BannerChoice::Keep => stored
                .diddy
                .as_ref()
                .and_then(|d| d.banner_mxc())
                .and_then(|uri| images::banner(uri, cx)),
            BannerChoice::Remove => None,
            BannerChoice::Replace(picked) => Some(picked.preview.clone()),
        };
        let has_banner = match &self.banner {
            BannerChoice::Keep => stored
                .diddy
                .as_ref()
                .is_some_and(|d| d.banner_mxc().is_some()),
            BannerChoice::Remove => false,
            BannerChoice::Replace(_) => true,
        };
        let banner = match banner_picture {
            Some(picture) => img(ImageSource::from(picture))
                .w_full()
                .h(px(80.))
                .rounded_md()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => h_flex()
                .w_full()
                .h(px(80.))
                .justify_center()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_color(theme.muted_foreground)
                .child(if has_banner {
                    "Loading banner…"
                } else {
                    "No banner"
                })
                .into_any_element(),
        };

        v_flex()
            .gap_3()
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Display name", theme))
                    .child(self.name.clone()),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Name colour", theme))
                    .child(h_flex().flex_wrap().gap_1p5().children(swatches).child(
                        Button::new("color-auto", "Automatic").on_click(
                            cx.listener(|this, _, window, cx| this.set_color("", window, cx)),
                        ),
                    ))
                    .child(self.color.clone())
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(preview_color)
                            .child(shown_name),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Profile picture", theme))
                    .child(
                        h_flex().gap_3().child(avatar).child(
                            Button::new("pick-avatar", "Choose picture…").on_click(
                                cx.listener(|this, _, _, cx| this.pick(Slot::Avatar, cx)),
                            ),
                        ),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(label("Banner", theme))
                    .child(banner)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("pick-banner", "Choose picture…").on_click(
                                cx.listener(|this, _, _, cx| this.pick(Slot::Banner, cx)),
                            ))
                            .when(has_banner, |row| {
                                row.child(Button::new("remove-banner", "Remove").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.banner = BannerChoice::Remove;
                                        cx.notify();
                                    }),
                                ))
                            }),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex().justify_between().child(label("Bio", theme)).child(
                            div()
                                .text_xs()
                                .text_color(if bio_chars > MAX_BIO_CHARS {
                                    theme.danger
                                } else {
                                    theme.muted_foreground
                                })
                                .child(format!("{bio_chars}/{MAX_BIO_CHARS}")),
                        ),
                    )
                    .child(self.bio.clone()),
            )
            .into_any_element()
    }

    fn set_color(&mut self, color: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.color
            .update(cx, |input, cx| input.set_value(color, window, cx));
        self.error = None;
        cx.notify();
    }
}

fn label(text: &'static str, theme: &Theme) -> impl IntoElement + use<> {
    div()
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

fn picked_picture(upload: ImageUpload) -> Result<Picked, String> {
    let format = images::sniff_format(&upload.data)
        .ok_or_else(|| "This picture cannot be shown.".to_owned())?;
    let preview = Arc::new(Image::from_bytes(format, upload.data.clone()));
    Ok(Picked { upload, preview })
}

impl Render for EditProfile {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let body = match &self.stored {
            Stored::Loading => h_flex()
                .justify_center()
                .py_6()
                .child(Spinner::new())
                .into_any_element(),
            Stored::Failed(error) => v_flex()
                .gap_2()
                .child(div().text_color(theme.danger).child(error.clone()))
                .child(
                    h_flex().child(
                        Button::new("profile-retry", "Try again")
                            .on_click(cx.listener(|this, _, window, cx| this.load(window, cx))),
                    ),
                )
                .into_any_element(),
            Stored::Ready(stored) => self.render_form(stored, &theme, cx),
        };
        // Leaves room for the title and the buttons in a small window.
        let max_height = (window.viewport_size().height - px(200.)).max(px(160.));

        let cancel = Button::new(
            "profile-cancel",
            if self.notice.is_some() {
                "Close"
            } else {
                "Cancel"
            },
        )
        .disabled(self.saving)
        .on_click(cx.listener(|this, _, _, cx| this.close(cx)));
        let save = (matches!(self.stored, Stored::Ready(_)) && self.notice.is_none()).then(|| {
            Button::new("profile-save", "Save")
                .primary()
                .loading(self.saving)
                .on_click(cx.listener(|this, _, _, cx| this.save(cx)))
        });

        let mut modal = Modal::new("edit-profile", "Edit profile")
            .width(px(440.))
            .child(
                div()
                    .id("edit-profile-body")
                    .max_h(max_height)
                    .overflow_y_scroll()
                    .child(body),
            )
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
            .children(self.notice.clone())
            .footer(cancel);
        if let Some(save) = save {
            modal = modal.footer(save);
        }

        div()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
            }))
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(modal)
    }
}
