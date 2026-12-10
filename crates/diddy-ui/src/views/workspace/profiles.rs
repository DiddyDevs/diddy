//! The profile dialogs as seen from the workspace: the card of a user and the
//! editor for the own profile. At most one is open.

use diddy_core::UserRef;
use gpui::prelude::*;
use gpui::{AnyElement, Entity, Focusable, Window};

use super::Workspace;
use crate::views::edit_profile::{EditProfile, EditProfileEvent};
use crate::views::profile_card::{ProfileCard, ProfileCardEvent};

pub(super) enum ProfileDialog {
    Card(Entity<ProfileCard>),
    Edit(Entity<EditProfile>),
}

impl Workspace {
    pub(super) fn open_profile_card(
        &mut self,
        user: UserRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let card = cx.new(|cx| ProfileCard::new(user, window, cx));
        cx.subscribe_in(
            &card,
            window,
            |this, _, event: &ProfileCardEvent, window, cx| match event {
                ProfileCardEvent::Close => this.close_profile(window, cx),
                ProfileCardEvent::Edit => this.open_profile_editor(window, cx),
            },
        )
        .detach();
        self.profile_dialog = Some(ProfileDialog::Card(card));
        cx.notify();
    }

    /// The card of the signed-in user, from the sidebar.
    pub(super) fn open_own_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let state = self.state.read(cx);
        let Some(id) = state.own_user_id().map(str::to_owned) else {
            return;
        };
        let name = state
            .profile(&id)
            .map_or_else(|| id.clone(), |profile| profile.name().to_owned());
        let user = UserRef {
            name,
            avatar_url: state.own_avatar_url.clone(),
            id,
        };
        self.open_profile_card(user, window, cx);
    }

    fn open_profile_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| EditProfile::new(window, cx));
        cx.subscribe_in(
            &editor,
            window,
            |this, _, EditProfileEvent::Close, window, cx| this.close_profile(window, cx),
        )
        .detach();
        self.profile_dialog = Some(ProfileDialog::Edit(editor));
        cx.notify();
    }

    fn close_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_dialog = None;
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    /// The open dialog, to be one of the last children of the workspace.
    pub(super) fn render_profile_dialog(&self) -> Option<AnyElement> {
        Some(match self.profile_dialog.as_ref()? {
            ProfileDialog::Card(card) => card.clone().into_any_element(),
            ProfileDialog::Edit(editor) => editor.clone().into_any_element(),
        })
    }
}
