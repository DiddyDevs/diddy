//! The profile card as seen from the workspace. At most one is open.

use diddy_core::UserRef;
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{Focusable, Window};

use super::Workspace;
use crate::views::OpenProfileSettings;
use crate::views::profile_card::{ProfileCard, ProfileCardEvent};

impl Workspace {
    pub(super) fn open_profile_card(
        &mut self,
        user: UserRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let card = cx.new(|cx| ProfileCard::new(user.clone(), window, cx));
        cx.subscribe_in(
            &card,
            window,
            |this, _, event: &ProfileCardEvent, window, cx| {
                this.close_profile_card(window, cx);
                if matches!(event, ProfileCardEvent::Edit) {
                    window.dispatch_action(OpenProfileSettings.boxed_clone(), cx);
                }
            },
        )
        .detach();
        self.member_panel_shows_profile(&user.id, &card, cx);
        self.profile_card = Some(card);
        cx.notify();
    }

    fn close_profile_card(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.profile_card = None;
        self.composer.focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}
