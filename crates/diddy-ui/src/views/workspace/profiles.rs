//! The profile card as seen from the workspace. At most one is open.

use diddy_core::UserRef;
use diddy_core::moderation::ModerationAction;
use diddy_core::settings::ROOM_LIST_WIDTH_DEFAULT;
use gpui::Action as _;
use gpui::prelude::*;
use gpui::{Focusable, Window};

use super::{Workspace, header};
use crate::components::{cover_tooltips, focus};
use crate::profile_card_model::kept_span;
use crate::views::OpenProfileSettings;
use crate::views::profile_card::{ProfileCard, ProfileCardEvent};
use crate::views::{member_panel, phone, sidebar, thread_list};

impl Workspace {
    /// Opens the card of `user` next to the mouse, which just clicked their
    /// name or avatar, for the room on screen.
    pub(super) fn open_profile_card(
        &mut self,
        user: UserRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.state.read(cx);
        let room_id = state
            .page
            .is_none()
            .then(|| state.selected_room.clone())
            .flatten();
        self.open_card_in(user, room_id, window, cx);
    }

    /// Asks the card's question about kicking or banning `user` from
    /// `room_id`, for the menu of the member list.
    pub(super) fn ask_moderation(
        &mut self,
        user: UserRef,
        room_id: String,
        action: ModerationAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_card_in(user, Some(room_id), window, cx);
        if let Some(card) = &self.profile_card {
            card.update(cx, |card, cx| card.ask_alone(action, window, cx));
        }
    }

    fn open_card_in(
        &mut self,
        user: UserRef,
        room_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let click = window.mouse_position();
        let state = self.state.read(cx);
        let width = f32::from(window.viewport_size().width);
        // Where the side panels start, so that the card does not cover the one
        // the person was clicked in.
        let mut panels = width;
        if state.show_members && header::members_fit(width) {
            panels -= f32::from(member_panel::PANEL_WIDTH);
        }
        if state.page.is_none() && (self.thread_panel().is_some() || self.thread_list().is_some()) {
            panels -= f32::from(thread_list::PANEL_WIDTH);
        }
        let keep = kept_span(
            f32::from(click.x),
            width,
            // Where the room starts: the list can be dragged wider.
            sidebar::RAIL_WIDTH
                + f32::from(ROOM_LIST_WIDTH_DEFAULT)
                + sidebar::extra_width(&self.sidebar, window, cx),
            (panels < width).then_some(panels),
        );
        cover_tooltips(window);
        let card = cx.new(|cx| ProfileCard::new(user.clone(), room_id, click, keep, window, cx));
        cx.subscribe_in(
            &card,
            window,
            |this, _, event: &ProfileCardEvent, window, cx| {
                this.close_profile_card(window, cx);
                match event {
                    ProfileCardEvent::Close => {}
                    // An action starts at the focus, which may be gone with the sheet of a phone.
                    ProfileCardEvent::Edit if this.state.read(cx).phone => {
                        phone::on_root(window, cx, |root, window, cx| {
                            root.open_profile_settings(window, cx)
                        })
                    }
                    ProfileCardEvent::Edit => {
                        window.dispatch_action(OpenProfileSettings.boxed_clone(), cx)
                    }
                    ProfileCardEvent::ExploreServer(server) => {
                        this.explore_server(server.clone(), cx)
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
        focus::offer(&self.composer.focus_handle(cx), window, cx);
        cx.notify();
    }
}
