//! The room list without a mouse: one stop for Tab, in which the arrows go
//! from row to row, and the shortcuts that open the next room from anywhere.

use gpui::prelude::*;
use gpui::{
    App, Context, Div, Global, KeyDownEvent, MouseButton, Stateful, WeakEntity, Window, actions,
    point, px,
};

use super::Sidebar;
use super::membership::Menu;
use crate::room_list_rows::{self as rows, ListKey, Row, Step};

actions!(
    room_list,
    [NextRoom, PreviousRoom, NextUnreadRoom, PreviousUnreadRoom]
);

/// The sidebar the shortcuts act on.
struct Current(WeakEntity<Sidebar>);

impl Global for Current {}

/// The shortcuts work wherever the focus is, like quick search.
pub fn step_room(step: Step, cx: &mut App) {
    let Some(sidebar) = cx
        .try_global::<Current>()
        .and_then(|current| current.0.upgrade())
    else {
        return;
    };
    // Whatever pressed the key may be busy with it.
    cx.defer(move |cx| sidebar.update(cx, |sidebar, cx| sidebar.step(step, cx)));
}

impl Sidebar {
    /// Makes this sidebar the one the shortcuts act on.
    pub(super) fn listen_to_shortcuts(cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        cx.set_global(Current(this));
    }

    fn step(&mut self, step: Step, cx: &mut Context<Self>) {
        // While Explore covers the list its rows may be out of date.
        if std::mem::take(&mut self.list_stale) {
            self.build_list(cx);
        }
        let selected = self.state.read(cx).selected_room.clone();
        let found = rows::step_room(&self.list_rows, selected.as_deref(), step).map(str::to_owned);
        if let Some(room_id) = found {
            let row = self
                .list_rows
                .iter()
                .position(|row| matches!(row, Row::Room { room, .. } if room.id == room_id));
            if let Some(ix) = row {
                self.cursor = Some(ix);
                self.list.scroll_to_reveal_item(ix);
            }
            self.state
                .update(cx, |state, cx| state.select_room(room_id, cx));
            return;
        }
        if !matches!(step, Step::NextUnread | Step::PreviousUnread) {
            return;
        }
        // Nothing new in this list: go to where there is.
        let state = self.state.read(cx);
        let elsewhere = state
            .rooms
            .iter()
            .filter(|room| !room.is_closed && Some(&room.id) != selected.as_ref())
            .find(|room| !crate::rail::Unread::of(room).is_empty())
            .map(|room| room.id.clone());
        if let Some(room_id) = elsewhere {
            self.state
                .update(cx, |state, cx| state.reveal_room(room_id, cx));
        }
    }

    /// The row the keyboard is on.
    fn cursor(&self) -> Option<usize> {
        self.cursor
            .filter(|ix| *ix < self.list_rows.len())
            .or_else(|| rows::first_stop(&self.list_rows))
    }

    /// The row to mark: the one the keyboard is on, while it is used.
    pub(super) fn keyboard_row(&self, window: &Window) -> Option<usize> {
        (window.last_input_was_keyboard() && self.list_focus.is_focused(window))
            .then(|| self.cursor())
            .flatten()
    }

    /// Lets the list take the keyboard as one stop for Tab.
    pub(super) fn with_keyboard(
        &self,
        list: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        list.track_focus(&self.list_focus)
            // A click leaves the focus where it is, as on buttons.
            .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
            .on_key_down(cx.listener(Self::on_list_key))
    }

    fn on_list_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // Not a key for something inside a row, such as "Rejoin".
        if !self.list_focus.is_focused(window) {
            return;
        }
        let keys = &event.keystroke.modifiers;
        let other = keys.alt || keys.control || keys.platform || keys.function;
        let Some(key) = rows::list_key(&event.keystroke.key, keys.shift, other) else {
            return;
        };
        let Some(current) = self.cursor() else {
            return;
        };
        cx.stop_propagation();
        match key {
            ListKey::Press => self.press_row(current, cx),
            ListKey::Fold(fold) => {
                if let Some(Row::Header(header)) = self.list_rows.get(current)
                    && header.folded != fold
                {
                    let category = header.category.clone();
                    self.toggle_category(&category, cx);
                }
            }
            ListKey::Menu => self.open_row_menu(current, cx),
            _ => {
                if let Some(next) = rows::move_stop(&self.list_rows, current, key) {
                    self.cursor = Some(next);
                    self.list.scroll_to_reveal_item(next);
                }
            }
        }
        cx.notify();
    }

    fn press_row(&mut self, ix: usize, cx: &mut Context<Self>) {
        self.cursor = Some(ix);
        match self.list_rows.get(ix) {
            Some(Row::Room { room, .. }) => {
                let room_id = room.id.clone();
                self.state
                    .update(cx, |state, cx| state.select_room(room_id, cx));
            }
            Some(Row::Header(header)) => {
                let category = header.category.clone();
                self.toggle_category(&category, cx);
            }
            Some(Row::Invites(_)) => self.open_invites(cx),
            _ => {}
        }
    }

    fn open_row_menu(&mut self, ix: usize, cx: &mut Context<Self>) {
        let (Some(Row::Room { room, .. }), Some(bounds)) =
            (self.list_rows.get(ix), self.list.bounds_for_item(ix))
        else {
            return;
        };
        let menu = Menu::Room {
            room_id: room.id.clone(),
            name: room.title().to_owned(),
        };
        let at = point(bounds.left() + px(40.), bounds.bottom());
        self.open_menu(at, menu, cx);
    }
}
