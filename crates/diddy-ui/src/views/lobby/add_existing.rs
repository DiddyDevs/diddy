use gpui::prelude::*;
use gpui::{
    AnyElement, Entity, EventEmitter, Focusable as _, FontWeight, SharedString, Window, div, px,
    uniform_list,
};

use crate::components::{Avatar, Button, InputEvent, Modal, TextInput, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::lobby_model::{Candidate, candidates};
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};
use diddy_i18n::t;

const LIST_HEIGHT: f32 = 320.;
const ROW_HEIGHT: f32 = 40.;

pub(super) enum AddExistingEvent {
    Close,
    /// Something was added to this space.
    Added(String),
}

pub(super) struct AddExisting {
    state: Entity<AppState>,
    space_id: String,
    /// Offer spaces instead of rooms.
    spaces: bool,
    search: Entity<TextInput>,
    /// IDs in the order they were picked.
    selected: Vec<String>,
    busy: bool,
    failed: Option<SharedString>,
}

impl EventEmitter<AddExistingEvent> for AddExisting {}

impl AddExisting {
    pub(super) fn new(
        space_id: String,
        spaces: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(t!("Search"))
        });
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| match event {
            InputEvent::Change => cx.notify(),
            InputEvent::PressEscape => cx.emit(AddExistingEvent::Close),
            _ => {}
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        Self {
            state: AppState::global(cx),
            space_id,
            spaces,
            search,
            selected: Vec::new(),
            busy: false,
            failed: None,
        }
    }

    fn found(&self, cx: &gpui::App) -> Vec<Candidate> {
        let state = self.state.read(cx);
        candidates(
            &state.rooms,
            &state.spaces,
            &self.space_id,
            self.spaces,
            self.search.read(cx).value(),
        )
    }

    fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        match self.selected.iter().position(|picked| picked == id) {
            Some(index) => {
                self.selected.remove(index);
            }
            None => self.selected.push(id.to_owned()),
        }
        cx.notify();
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.selected.is_empty() {
            return;
        }
        self.busy = true;
        self.failed = None;
        cx.notify();
        let request = self
            .state
            .read(cx)
            .core()
            .add_space_children(self.space_id.clone(), self.selected.clone());
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(()) => cx.emit(AddExistingEvent::Added(this.space_id.clone())),
                    Err(err) => {
                        tracing::warn!("adding to a space failed: {err:#}");
                        this.failed = Some(t!("Failed to apply changes! Please try again.").into());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_row(&self, candidate: &Candidate, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let picked = self.selected.contains(&candidate.id);
        let id = candidate.id.clone();
        let row = h_flex()
            .id(SharedString::from(format!("add-existing-{}", candidate.id)))
            .w_full()
            .h(px(ROW_HEIGHT - 4.))
            .px(px(8.))
            .gap(px(8.))
            .rounded(radius::CONTROL)
            .cursor_pointer()
            .when(picked, |el| {
                el.bg(theme.success_container)
                    .text_color(theme.success_on_container)
            })
            .when(!picked, |el| el.hover(|el| el.bg(theme.list_hover)))
            .child(
                Avatar::new(candidate.name.clone())
                    .seed(candidate.id.clone())
                    .image(candidate.avatar_url.clone())
                    .tinted()
                    .radius(px(8.))
                    .size(px(24.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(candidate.name.clone()),
            )
            .when(picked, |el| el.child(icon(Icon::Check, px(16.))))
            .on_click(cx.listener(move |this, _, _, cx| this.pick(&id, cx)));
        div()
            .w_full()
            .h(px(ROW_HEIGHT))
            .child(row)
            .into_any_element()
    }
}

/// The title and text when there is nothing to list.
fn nothing(spaces: bool, query: &str) -> (&'static str, String) {
    let kind = if spaces { t!("Spaces") } else { t!("Rooms") };
    let query = query.trim();
    if query.is_empty() {
        let title = if spaces {
            t!("No Spaces")
        } else {
            t!("No Rooms")
        };
        (
            title,
            t!("You do not have any {{kind}} to display yet.", kind = kind),
        )
    } else {
        (
            t!("No Match Found"),
            t!("No match found for \"{{query}}\".", query = query),
        )
    }
}

impl Render for AddExisting {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let count = self.found(cx).len();
        let list = if count == 0 {
            let (title, text) = nothing(self.spaces, self.search.read(cx).value());
            v_flex()
                .h(px(LIST_HEIGHT))
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                .child(
                    div()
                        .text_size(fs(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .child(text),
                )
                .into_any_element()
        } else {
            uniform_list(
                "add-existing-rows",
                count,
                cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                    let found = this.found(cx);
                    found
                        .get(range)
                        .unwrap_or_default()
                        .iter()
                        .map(|candidate| this.render_row(candidate, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .h(px(LIST_HEIGHT))
            .into_any_element()
        };
        let picked = self.selected.len();
        let modal = Modal::new("add-existing", t!("Add Existing"))
            .on_close(cx.listener(|_, _, _, cx| cx.emit(AddExistingEvent::Close)))
            .child(self.search.clone())
            .child(list)
            .children(
                self.failed
                    .clone()
                    .map(|failed| div().text_color(theme.danger).child(failed)),
            );
        if picked == 0 {
            return modal;
        }
        modal
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("Apply when ready. ({{count}} Selected)", count = picked)),
            )
            .footer(
                Button::new("add-existing-reset", t!("Reset"))
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selected.clear();
                        cx.notify();
                    })),
            )
            .footer(
                Button::new("add-existing-apply", t!("Apply Changes"))
                    .primary()
                    .loading(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_list_says_why() {
        assert_eq!(
            nothing(false, " "),
            (
                "No Rooms",
                "You do not have any Rooms to display yet.".into()
            )
        );
        assert_eq!(nothing(true, "").0, "No Spaces");
        assert_eq!(
            nothing(true, "zz "),
            ("No Match Found", "No match found for \"zz\".".into())
        );
    }
}
