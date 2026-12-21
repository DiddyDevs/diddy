//! "Add Room", "Add Space" and the "⋮" of a room or sub-space. What they
//! offer is in [`crate::lobby_model`].

use diddy_core::{CoreFuture, SpaceChild};
use gpui::prelude::*;
use gpui::{AnyElement, ClickEvent, ElementId, Pixels, Point, Window, div, px};

use super::LobbyView;
use super::add_existing::{AddExisting, AddExistingEvent};
use crate::components::{ContextMenu, icon};
use crate::icons::Icon;
use crate::lobby_model::{ADD_ROOM, ADD_SPACE, AddEntry, Item, ItemEntry, item_menu};
use crate::space_order;
use crate::theme::{ActiveTheme as _, radius};
use diddy_i18n::t;

/// The open menu of the lobby.
pub(super) struct OpenMenu {
    at: Point<Pixels>,
    kind: MenuKind,
}

enum MenuKind {
    AddRoom(String),
    AddSpace(String),
    Item {
        child: SpaceChild,
        parent: String,
        /// Whether the user may invite there; `None` until known.
        can_invite: Option<bool>,
    },
}

impl LobbyView {
    /// Whether the user may change what `space_id` lists, as far as known.
    pub(super) fn may_edit(&self, space_id: &str) -> bool {
        self.editable.get(space_id).copied().unwrap_or(false)
    }

    /// Asks for the right to edit of every space shown that was not asked
    /// about yet.
    pub(super) fn check_rights(&mut self, cx: &mut Context<Self>) {
        let open = self.open_sections(cx);
        let state = self.state.read(cx);
        let unknown: Vec<String> = self
            .tree
            .sections(open)
            .iter()
            .map(|section| section.space_id)
            .filter(|id| !self.editable.contains_key(*id))
            .filter(|id| state.spaces.iter().any(|space| space.id == *id))
            .map(str::to_owned)
            .collect();
        for space_id in unknown {
            // No until the answer is there, and asked only once.
            self.editable.insert(space_id.clone(), false);
            let request = self
                .state
                .read(cx)
                .core()
                .can_add_to_space(space_id.clone());
            cx.spawn(async move |this, cx| {
                let may = request.await.unwrap_or(false);
                this.update(cx, |this, cx| {
                    this.editable.insert(space_id, may);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    pub(super) fn open_add_menu(
        &mut self,
        at: Point<Pixels>,
        space_id: String,
        spaces: bool,
        cx: &mut Context<Self>,
    ) {
        let kind = if spaces {
            MenuKind::AddSpace(space_id)
        } else {
            MenuKind::AddRoom(space_id)
        };
        self.menu = Some(OpenMenu { at, kind });
        cx.notify();
    }

    /// What the menu of `child`, listed in `parent`, is about.
    fn menu_item(&self, child: &SpaceChild, parent: &str, cx: &Context<Self>) -> Item {
        let state = self.state.read(cx);
        let joined = state.is_joined(&child.room_id);
        // Top-level spaces always have their tile.
        let pinnable =
            joined && child.is_space && space_order::offers_unpin(&child.room_id, &state.spaces);
        Item {
            joined,
            pinned: pinnable.then(|| {
                let items = space_order::rail_items(&state.space_order, &state.spaces);
                space_order::is_pinned(&items, &child.room_id)
            }),
            suggested: child.suggested,
            may_edit_parent: self.may_edit(parent),
            is_direct: joined
                && state
                    .rooms
                    .iter()
                    .any(|room| room.id == child.room_id && room.is_direct),
        }
    }

    /// The "⋮" of a room or sub-space; nothing if its menu would be empty.
    pub(super) fn item_button(
        &self,
        child: &SpaceChild,
        parent: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if item_menu(self.menu_item(child, parent, cx)).is_empty() {
            return None;
        }
        let theme = cx.theme().clone();
        let open = matches!(
            &self.menu,
            Some(OpenMenu { kind: MenuKind::Item { child: shown, .. }, .. })
                if shown.room_id == child.room_id
        );
        let id = ElementId::Name(format!("lobby-item-{parent}-{}", child.room_id).into());
        let child = child.clone();
        let parent = parent.to_owned();
        Some(
            div()
                .id(id)
                .flex()
                .flex_none()
                .size(px(32.))
                .items_center()
                .justify_center()
                .rounded(radius::CONTROL)
                .cursor_pointer()
                .when(open, |el| el.bg(theme.list_active))
                .when(!open, |el| el.hover(|el| el.bg(theme.list_hover)))
                .child(icon(Icon::VerticalDots, px(16.)).filled(open))
                .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.open_item_menu(event.position(), child.clone(), parent.clone(), cx)
                }))
                .into_any_element(),
        )
    }

    fn open_item_menu(
        &mut self,
        at: Point<Pixels>,
        child: SpaceChild,
        parent: String,
        cx: &mut Context<Self>,
    ) {
        if self.state.read(cx).is_joined(&child.room_id) {
            let room_id = child.room_id.clone();
            let request = self.state.read(cx).core().can_invite(room_id.clone());
            cx.spawn(async move |this, cx| {
                let may = request.await.unwrap_or(false);
                this.update(cx, |this, cx| {
                    if let Some(OpenMenu {
                        kind:
                            MenuKind::Item {
                                child, can_invite, ..
                            },
                        ..
                    }) = &mut this.menu
                        && child.room_id == room_id
                    {
                        *can_invite = Some(may);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
        self.menu = Some(OpenMenu {
            at,
            kind: MenuKind::Item {
                child,
                parent,
                can_invite: None,
            },
        });
        cx.notify();
    }

    pub(super) fn render_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let open = self.menu.as_ref()?;
        let view = cx.weak_entity();
        let mut menu = ContextMenu::new(open.at, move |_, cx| {
            view.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            })
            .ok();
        })
        .align_end();
        match &open.kind {
            MenuKind::AddRoom(space_id) => {
                for entry in ADD_ROOM {
                    let view = cx.weak_entity();
                    let space_id = space_id.clone();
                    let beta = (entry == AddEntry::VoiceRoom).then(|| t!("Beta").into());
                    menu = menu.item(entry.label(), beta, false, move |_, window, cx| {
                        view.update(cx, |this, cx| this.add(entry, space_id.clone(), window, cx))
                            .ok();
                    });
                }
            }
            MenuKind::AddSpace(space_id) => {
                for entry in ADD_SPACE {
                    let view = cx.weak_entity();
                    let space_id = space_id.clone();
                    menu = menu.item(entry.label(), None, false, move |_, window, cx| {
                        view.update(cx, |this, cx| this.add(entry, space_id.clone(), window, cx))
                            .ok();
                    });
                }
            }
            MenuKind::Item {
                child,
                parent,
                can_invite,
            } => {
                let groups = item_menu(self.menu_item(child, parent, cx));
                for (index, group) in groups.into_iter().enumerate() {
                    if index > 0 {
                        menu = menu.separator();
                    }
                    for entry in group {
                        let view = cx.weak_entity();
                        let child = child.clone();
                        let parent = parent.clone();
                        menu = menu.item(entry.label(), None, false, move |_, window, cx| {
                            view.update(cx, |this, cx| {
                                this.run_item(entry, &child, &parent, window, cx)
                            })
                            .ok();
                        });
                        menu = match entry {
                            ItemEntry::Invite => menu.accent().disabled(*can_invite != Some(true)),
                            ItemEntry::Leave | ItemEntry::Remove => menu.danger(),
                            _ => menu,
                        };
                    }
                }
            }
        }
        Some(menu)
    }

    fn add(
        &mut self,
        entry: AddEntry,
        space_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dialogs, _) = self.sidebar.read(cx).room_actions();
        match entry {
            AddEntry::ChatRoom | AddEntry::VoiceRoom => {
                let name = self
                    .state
                    .read(cx)
                    .spaces
                    .iter()
                    .find(|space| space.id == space_id)
                    .map(|space| space.name.clone())
                    .unwrap_or_default();
                let voice = entry == AddEntry::VoiceRoom;
                dialogs.update(cx, |dialogs, cx| {
                    dialogs.open_create_in(space_id, name, voice, window, cx)
                });
            }
            AddEntry::NewSpace => dialogs.update(cx, |dialogs, cx| {
                dialogs.open_create_space_in(space_id, window, cx)
            }),
            AddEntry::ExistingRoom | AddEntry::ExistingSpace => {
                let spaces = entry == AddEntry::ExistingSpace;
                let picker = cx.new(|cx| AddExisting::new(space_id, spaces, window, cx));
                cx.subscribe(&picker, |this, _, event: &AddExistingEvent, cx| {
                    if let AddExistingEvent::Added(space_id) = event
                        && let Some(request) = this.tree.refresh(space_id)
                    {
                        this.send(request, cx);
                    }
                    this.adding = None;
                    cx.notify();
                })
                .detach();
                self.adding = Some(picker);
                cx.notify();
            }
        }
    }

    fn run_item(
        &mut self,
        entry: ItemEntry,
        child: &SpaceChild,
        parent: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (dialogs, room_menu) = self.sidebar.read(cx).room_actions();
        let id = child.room_id.clone();
        let name = child.name.clone();
        match entry {
            ItemEntry::Pin | ItemEntry::Unpin => self.state.update(cx, |state, cx| {
                let items = space_order::rail_items(&state.space_order, &state.spaces);
                let next = if entry == ItemEntry::Pin {
                    space_order::pin(&items, &id)
                } else {
                    space_order::unpin(&items, &id)
                };
                state.save_space_order(next, cx);
            }),
            ItemEntry::Invite => {
                dialogs.update(cx, |dialogs, cx| dialogs.open_invite(id, window, cx))
            }
            ItemEntry::Settings => {
                room_menu.update(cx, |menu, cx| menu.open_settings(id, window, cx))
            }
            ItemEntry::Leave if child.is_space => {
                dialogs.update(cx, |dialogs, cx| dialogs.open_leave_space(id, name, cx))
            }
            ItemEntry::Leave => dialogs.update(cx, |dialogs, cx| dialogs.open_leave(id, name, cx)),
            ItemEntry::CloseDm => room_menu.update(cx, |menu, cx| menu.close_dm(id, cx)),
            ItemEntry::SetSuggested | ItemEntry::UnsetSuggested => {
                let suggested = entry == ItemEntry::SetSuggested;
                let request = self.state.read(cx).core().set_space_child_suggested(
                    parent.to_owned(),
                    id.clone(),
                    suggested,
                );
                let parent = parent.to_owned();
                self.change(request, name, cx, move |this| {
                    this.tree.set_suggested(&parent, &id, suggested)
                });
            }
            ItemEntry::Remove => {
                let request = self
                    .state
                    .read(cx)
                    .core()
                    .remove_space_child(parent.to_owned(), id.clone());
                let parent = parent.to_owned();
                self.change(request, name, cx, move |this| {
                    this.tree.remove_child(&parent, &id)
                });
            }
        }
    }

    /// Waits for a change to the space and then shows it, or says why not.
    fn change(
        &mut self,
        request: CoreFuture<()>,
        name: String,
        cx: &mut Context<Self>,
        show: impl FnOnce(&mut Self) + 'static,
    ) {
        self.error = None;
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => show(this),
                    Err(err) => {
                        this.error = Some(
                            t!(
                                "{{name}}: {{error}}",
                                name = name,
                                error = format!("{err:#}")
                            )
                            .into(),
                        )
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}
