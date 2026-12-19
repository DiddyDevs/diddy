//! Explore's column next to the rail, "Explore Community", as in the
//! previous client (`app/pages/client/explore/Explore.tsx`): Featured, the
//! user's own server, the "Servers" list and "Add Server" with its dialog.
//! The servers the user adds are remembered in the settings.

use diddy_core::SessionState;
use gpui::prelude::*;
use gpui::{
    AnyElement, ElementId, Entity, Focusable, FontWeight, SharedString, Window, anchored, deferred,
    div, point, px,
};

use super::sidebar::HEADER_HEIGHT;
use crate::components::{Button, InputEvent, Modal, TextInput, h_flex, icon, v_flex};
use crate::explore_model::{ExploreTarget, server_input, server_list, with_server, without_server};
use crate::icons::Icon;
use crate::settings;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, Theme, font_size, radius};

pub struct ExploreNav {
    state: Entity<AppState>,
    /// The "Add Server" dialog, while open.
    dialog: Option<AddServer>,
    /// The server row under the pointer: it shows its remove button.
    hovered: Option<String>,
}

struct AddServer {
    input: Entity<TextInput>,
    error: Option<&'static str>,
}

/// The user's own server, from their ID.
fn own_server(state: &AppState) -> String {
    match &state.session {
        SessionState::LoggedIn { user_id, .. } => user_id
            .split_once(':')
            .map_or_else(String::new, |(_, server)| server.to_owned()),
        _ => String::new(),
    }
}

impl ExploreNav {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let state = AppState::global(cx);
        cx.observe(&state, |_, _, cx| cx.notify()).detach();
        cx.observe(&settings::store(cx), |_, _, cx| cx.notify())
            .detach();
        Self {
            state,
            dialog: None,
            hovered: None,
        }
    }

    fn open(&mut self, target: ExploreTarget, cx: &mut Context<Self>) {
        self.state
            .update(cx, |state, cx| state.open_explore(target, cx));
    }

    fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| TextInput::new(window, cx).placeholder("matrix.org"));
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { .. } => this.view_server(cx),
                InputEvent::PressEscape => {
                    this.dialog = None;
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        input.focus_handle(cx).focus(window, cx);
        self.dialog = Some(AddServer { input, error: None });
        cx.notify();
    }

    /// "View": opens the server's directory and keeps it in the list.
    fn view_server(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.as_mut() else {
            return;
        };
        let server = match server_input(dialog.input.read(cx).value()) {
            Ok(server) => server,
            Err(error) => {
                dialog.error = Some(error);
                cx.notify();
                return;
            }
        };
        self.dialog = None;
        let own = own_server(self.state.read(cx));
        settings::edit(cx, |settings| {
            settings.explore_servers = with_server(&settings.explore_servers, &server, &own);
        });
        self.open(ExploreTarget::Server(server), cx);
    }

    fn remove_server(&mut self, server: String, cx: &mut Context<Self>) {
        settings::edit(cx, |settings| {
            settings.explore_servers = without_server(&settings.explore_servers, &server);
        });
        let showing = matches!(
            &self.state.read(cx).explore,
            ExploreTarget::Server(shown) if shown.eq_ignore_ascii_case(&server)
        );
        if showing {
            self.open(ExploreTarget::Featured, cx);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_row(
        &self,
        id: ElementId,
        glyph: Icon,
        label: SharedString,
        selected: bool,
        target: ExploreTarget,
        removable: Option<String>,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hover = theme.list_hover;
        let hovered = removable
            .as_ref()
            .is_some_and(|server| self.hovered.as_deref() == Some(server));
        let hover_key = removable.clone();
        h_flex()
            .id(id)
            .h(px(36.))
            .w_full()
            .flex_none()
            .pl(px(8.))
            .pr(px(4.))
            .gap(px(8.))
            .rounded(radius::ROW)
            .cursor_pointer()
            .text_size(px(font_size::BODY))
            .font_weight(FontWeight::MEDIUM)
            .when(selected, |el| el.bg(theme.list_active))
            .when(!selected, |el| el.hover(move |el| el.bg(hover)))
            .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                let key = if *over { hover_key.clone() } else { None };
                if this.hovered != key && (*over || this.hovered == hover_key) {
                    this.hovered = key;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .size(px(24.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .child(icon(glyph, px(16.)).filled(selected)),
            )
            .child(div().flex_1().min_w_0().truncate().child(label))
            .children(removable.filter(|_| hovered).map(|server| {
                div()
                    .id(ElementId::Name(format!("explore-remove-{server}").into()))
                    .size(px(28.))
                    .flex()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .rounded(radius::CONTROL)
                    .hover(move |el| el.bg(hover))
                    .tooltip(|_, cx| crate::components::Tooltip::text("Remove", cx))
                    .child(icon(Icon::Cross, px(14.)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.remove_server(server.clone(), cx);
                    }))
            }))
            .on_click(cx.listener(move |this, _, _, cx| this.open(target.clone(), cx)))
            .into_any_element()
    }

    fn render_dialog(
        &self,
        window: &Window,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let dialog = self.dialog.as_ref()?;
        let modal = Modal::new("explore-add-server", "Add Server")
            .on_close(cx.listener(|this, _, _, cx| {
                this.dialog = None;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(font_size::BODY))
                    .child("Add server name to explore public communities."),
            )
            .child(
                v_flex()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(font_size::CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Server Name"),
                    )
                    .child(
                        div()
                            .h(px(40.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(radius::CONTROL)
                            .bg(theme.input_background)
                            .border_1()
                            .border_color(theme.input_border)
                            .child(dialog.input.clone()),
                    )
                    .children(dialog.error.map(|error| {
                        div()
                            .text_size(px(font_size::CAPTION))
                            .text_color(theme.danger)
                            .child(error)
                    })),
            )
            .footer(
                Button::new("explore-add-cancel", "Cancel")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.dialog = None;
                        cx.notify();
                    })),
            )
            .footer(
                Button::new("explore-add-view", "View")
                    .primary()
                    .on_click(cx.listener(|this, _, _, cx| this.view_server(cx))),
            );
        // Over the whole window, not just this column.
        let size = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .position(point(px(0.), px(0.)))
                    .child(div().relative().w(size.width).h(size.height).child(modal)),
            )
            .with_priority(2)
            .into_any_element(),
        )
    }
}

impl Render for ExploreNav {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let state = self.state.read(cx);
        let own = own_server(state);
        let target = state.explore.clone();
        let added = settings::current(cx).explore_servers;
        let is_shown = |server: &str| matches!(&target, ExploreTarget::Server(s) if s.eq_ignore_ascii_case(server));

        let mut top = vec![self.nav_row(
            "explore-featured".into(),
            Icon::Bulb,
            "Featured".into(),
            target == ExploreTarget::Featured,
            ExploreTarget::Featured,
            None,
            &theme,
            cx,
        )];
        if !own.is_empty() {
            top.push(self.nav_row(
                "explore-own-server".into(),
                Icon::Server,
                own.clone().into(),
                is_shown(&own),
                ExploreTarget::Server(own.clone()),
                None,
                &theme,
                cx,
            ));
        }
        let servers: Vec<AnyElement> = server_list(&own, &added)
            .into_iter()
            .map(|entry| {
                self.nav_row(
                    ElementId::Name(format!("explore-server-{}", entry.name).into()),
                    Icon::Server,
                    entry.name.clone().into(),
                    is_shown(&entry.name),
                    ExploreTarget::Server(entry.name.clone()),
                    entry.removable.then(|| entry.name.clone()),
                    &theme,
                    cx,
                )
            })
            .collect();
        let servers_section = (!servers.is_empty()).then(|| {
            v_flex()
                .flex_none()
                .child(
                    div()
                        .h(px(32.))
                        .pl(px(8.))
                        .flex()
                        .items_center()
                        .text_size(px(font_size::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground.opacity(0.75))
                        .child("Servers"),
                )
                .children(servers)
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                h_flex()
                    .h(px(HEADER_HEIGHT))
                    .flex_none()
                    .pl(px(16.))
                    .pr(px(8.))
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(font_size::CALLOUT))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Explore Community"),
                    ),
            )
            .child(
                v_flex()
                    .id("explore-nav")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(8.))
                    .pt(px(8.))
                    .gap(px(12.))
                    .child(v_flex().flex_none().children(top))
                    .children(servers_section)
                    .child(
                        v_flex().flex_none().child(
                            Button::new("explore-add-server", "Add Server")
                                .secondary()
                                .before(icon(Icon::Plus, px(14.)))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.open_dialog(window, cx)),
                                ),
                        ),
                    ),
            )
            .children(self.render_dialog(window, &theme, cx))
    }
}
