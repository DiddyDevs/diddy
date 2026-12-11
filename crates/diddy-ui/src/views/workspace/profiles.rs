//! The profile card as seen from the workspace. At most one is open.

use diddy_core::UserRef;
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{Focusable, Window};

use super::Workspace;
use crate::views::OpenProfileSettings;
use crate::views::profile_card::{ProfileCard, ProfileCardEvent};

impl Workspace {
    /// Opens the card of `user` next to the mouse, which just clicked their
    /// name or avatar, for the room on screen.
    pub(super) fn open_profile_card(
        &mut self,
        user: UserRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let click = window.mouse_position();
        let state = self.state.read(cx);
        let room_id = state
            .page
            .is_none()
            .then(|| state.selected_room.clone())
            .flatten();
        let card = cx.new(|cx| ProfileCard::new(user.clone(), room_id, click, window, cx));
        cx.subscribe_in(
            &card,
            window,
            |this, _, event: &ProfileCardEvent, window, cx| {
                this.close_profile_card(window, cx);
                match event {
                    ProfileCardEvent::Close => {}
                    ProfileCardEvent::Edit => {
                        window.dispatch_action(OpenProfileSettings.boxed_clone(), cx)
                    }
                    ProfileCardEvent::ExploreServer(server) => {
                        this.explore_server(server.clone(), window, cx)
                    }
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
