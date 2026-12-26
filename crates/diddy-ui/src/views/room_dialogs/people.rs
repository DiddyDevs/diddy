//! Choosing people: chips for the chosen ones above a field, and under it the
//! people one talked to recently or what the user directory finds. Up and Down
//! move through the list, Enter picks, Enter in the empty field submits.

use std::time::Duration;

use diddy_core::{MemberSummary, UserSuggestion};
use gpui::prelude::*;
use gpui::{
    Entity, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, SharedString,
    Subscription, Window, div, px,
};

use super::choice::section_label;
use crate::components::{Avatar, InputEvent, TextInput, focus, h_flex, icon, v_flex};
use crate::create_model::{Present, people_rows, people_targets, recent_people, typed_id};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::people_search_model::Search;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

/// How long the typing pauses before the user directory is asked.
const SUGGEST_DELAY: Duration = Duration::from_millis(300);

pub(crate) enum PeopleEvent {
    /// The field or the chosen people changed.
    Changed,
    /// Enter in the empty field.
    Submit,
    /// Escape in the field.
    Escape,
}

pub(crate) struct PeoplePicker {
    state: Entity<AppState>,
    input: Entity<TextInput>,
    title: &'static str,
    /// Picking another person replaces the chosen one.
    single: bool,
    chosen: Vec<UserSuggestion>,
    /// Who is in the room people are chosen for.
    present: Present,
    search: Search,
    _keys: Subscription,
}

impl EventEmitter<PeopleEvent> for PeoplePicker {}

impl Focusable for PeoplePicker {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl PeoplePicker {
    pub(crate) fn new(
        title: &'static str,
        single: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Search)
                .placeholder(diddy_i18n::t!("Name or @username:server"))
        });
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => this.typed(cx),
                InputEvent::PressEnter { .. } => this.enter(window, cx),
                InputEvent::PressEscape => cx.emit(PeopleEvent::Escape),
                _ => {}
            },
        )
        .detach();
        // Backspace in the empty field takes back the last chosen person. The
        // field takes the key for itself, so it is heard before it gets it.
        let picker = cx.entity().downgrade();
        let own_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() != own_window
                || event.keystroke.key != "backspace"
                || event.keystroke.modifiers.modified()
            {
                return;
            }
            let Some(picker) = picker.upgrade() else {
                return;
            };
            let this = picker.read(cx);
            if this.chosen.is_empty()
                || !this.input.focus_handle(cx).is_focused(window)
                || !this.input.read(cx).value().is_empty()
            {
                return;
            }
            cx.stop_propagation();
            picker.update(cx, |this, cx| {
                this.chosen.pop();
                cx.emit(PeopleEvent::Changed);
                cx.notify();
            });
        });
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        Self {
            state,
            input,
            title,
            single,
            chosen: Vec::new(),
            present: Present::default(),
            search: Search::default(),
            _keys: keys,
        }
    }

    fn own_id<'a>(&self, cx: &'a gpui::App) -> Option<&'a str> {
        self.state.read(cx).own_user_id()
    }

    fn chosen_ids(&self) -> Vec<&str> {
        self.chosen.iter().map(|p| p.user_id.as_str()).collect()
    }

    /// Whom the dialog acts on.
    pub(crate) fn targets(&self, cx: &gpui::App) -> Vec<String> {
        people_targets(
            &self.chosen_ids(),
            self.present.unless_there(self.input.read(cx).value()),
            self.own_id(cx),
        )
    }

    /// The members of the room people are chosen for: they are not offered.
    pub(crate) fn members_loaded(&mut self, members: &[MemberSummary], cx: &mut Context<Self>) {
        self.present.loaded(members);
        cx.notify();
    }

    /// Takes away the chips of the people that were dealt with, and what is in
    /// the field.
    pub(crate) fn finish(&mut self, done: &[String], window: &mut Window, cx: &mut Context<Self>) {
        self.chosen.retain(|person| !done.contains(&person.user_id));
        self.present.invited(done);
        let typed = self.input.read(cx).value().trim().to_owned();
        if done.contains(&typed) {
            self.clear_field(window, cx);
        }
        cx.notify();
    }

    fn rows(&self, cx: &gpui::App) -> Vec<UserSuggestion> {
        let state = self.state.read(cx);
        let typed = self.input.read(cx).value();
        people_rows(
            &recent_people(&state.rooms),
            self.search.found(),
            typed,
            &self.present.left_out(typed, &self.chosen_ids()),
            state.own_user_id(),
        )
    }

    fn clear_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.search.typed("");
    }

    fn choose(&mut self, person: UserSuggestion, window: &mut Window, cx: &mut Context<Self>) {
        if self.present.has(&person.user_id) {
            return;
        }
        if self.single {
            self.chosen.clear();
        }
        self.chosen.push(person);
        self.clear_field(window, cx);
        self.input.focus_handle(cx).focus(window, cx);
        cx.emit(PeopleEvent::Changed);
        cx.notify();
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        if let Some(person) = self.search.highlighted().and_then(|ix| rows.get(ix)) {
            self.choose(person.clone(), window, cx);
            return;
        }
        // Not listed: the dialog says what is wrong with it.
        if typed_id(self.input.read(cx).value(), self.own_id(cx)).is_none() {
            cx.emit(PeopleEvent::Submit);
        }
    }

    /// Up and Down move the highlighted row, which the field passes on.
    fn arrows(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let down = match event.keystroke.key.as_str() {
            "down" => true,
            "up" => false,
            _ => return,
        };
        let count = self.rows(cx).len();
        self.search.step(down, count);
        cx.notify();
    }

    fn typed(&mut self, cx: &mut Context<Self>) {
        let question = self.search.typed(self.input.read(cx).value());
        cx.emit(PeopleEvent::Changed);
        cx.notify();
        let Some((ticket, term)) = question else {
            return;
        };
        let state = self.state.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SUGGEST_DELAY).await;
            let request = this
                .update(cx, |this, cx| {
                    this.search
                        .current(ticket)
                        .then(|| state.read(cx).core().search_users(term))
                })
                .ok()
                .flatten();
            let Some(request) = request else {
                return;
            };
            // A failed search only leaves the list short; typing the full ID
            // still works.
            let found = request.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.search.answered(ticket, found) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }
}

fn avatar(person: &UserSuggestion, size: f32) -> Avatar {
    Avatar::new(person.name().to_owned())
        .seed(person.user_id.clone())
        .image(person.avatar_url.clone())
        .size(px(size))
}

impl Render for PeoplePicker {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows = self.rows(cx);
        let typed = !self.input.read(cx).value().trim().is_empty();
        let chosen = self.chosen.clone();
        let chips: Vec<_> = chosen
            .iter()
            .enumerate()
            .map(|(ix, person)| {
                let user_id = person.user_id.clone();
                let chip = h_flex()
                    .id(("people-chip", ix))
                    .flex_none()
                    .max_w(px(220.))
                    .min_h(fs(28.))
                    .when(crate::state::on_phone(cx), |el| {
                        el.min_h(px(crate::phone_model::TOUCH_TARGET))
                    })
                    .pl(px(4.))
                    .pr(px(8.))
                    .gap(px(6.))
                    .rounded_full()
                    .bg(theme.primary_container)
                    .text_color(theme.primary_on_container)
                    .text_size(fs(font_size::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .child(avatar(person, 20.))
                    .child(div().min_w_0().truncate().child(person.name().to_owned()))
                    .child(icon(Icon::Cross, px(12.)));
                focus::control(chip, &theme)
                    .cursor_pointer()
                    .hover(|el| el.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.chosen.retain(|person| person.user_id != user_id);
                        cx.emit(PeopleEvent::Changed);
                        cx.notify();
                    }))
            })
            .collect();
        let heading: SharedString = if typed {
            diddy_i18n::t!("People").into()
        } else {
            diddy_i18n::tc!("people", "Recent").into()
        };
        let highlighted = self.search.highlighted();
        let phone = theme.cell.is_some();
        let list = (!rows.is_empty()).then(|| {
            v_flex()
                .gap(px(2.))
                .child(
                    div()
                        .pb(px(2.))
                        .text_size(fs(font_size::CAPTION2))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.muted_foreground)
                        .child(heading),
                )
                .children(rows.into_iter().enumerate().map(|(ix, person)| {
                    let picture = if phone { 40. } else { 28. };
                    let note = self.present.note(&person.user_id);
                    let row = h_flex()
                        .id(("people-row", ix))
                        .min_h(fs(if phone { 56. } else { 44. }))
                        .px(px(if phone { 4. } else { 8. }))
                        .gap(px(10.))
                        .rounded(radius::CONTROL)
                        .when(highlighted == Some(ix), |el| el.bg(theme.list_hover))
                        .child(avatar(&person, picture))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(person.name().to_owned()))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(fs(font_size::CAPTION))
                                        .text_color(theme.muted_foreground)
                                        .child(person.user_id.clone()),
                                ),
                        )
                        .children(note.map(|note| {
                            div()
                                .flex_none()
                                .text_size(fs(font_size::CAPTION))
                                .text_color(theme.muted_foreground)
                                .child(note)
                        }));
                    if note.is_some() {
                        return row.into_any_element();
                    }
                    let hover = theme.list_hover;
                    focus::control(row, &theme)
                        .cursor_pointer()
                        .hover(move |el| el.bg(hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.choose(person.clone(), window, cx)
                        }))
                        .into_any_element()
                }))
        });
        v_flex()
            .gap(px(8.))
            .text_size(fs(font_size::BODY))
            .line_height(fs(18.))
            .on_key_down(cx.listener(Self::arrows))
            .child(section_label(self.title, &theme))
            .when(!self.chosen.is_empty(), |el| {
                el.child(h_flex().flex_wrap().gap(px(6.)).children(chips))
            })
            .child(self.input.clone())
            .children(list)
    }
}
