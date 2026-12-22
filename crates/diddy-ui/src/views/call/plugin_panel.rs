use diddy_plugins::call_view::{
    ButtonPress, CallPanel, CallToast, ChoiceControl, PanelAction, PanelControl, VolumeControl,
};
use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClickEvent, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    Pixels, canvas, div, px, relative,
};

use super::plugin_dialog::{PluginDialog, PluginDialogClosed};
use super::widgets::{Tone, control_button, menu_row, popover};
use super::{BarMenu, CallView};
use crate::components::{Button, Tooltip, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::plugin_page::{self, current_presentation};
use crate::plugin_page_model::{
    Presentation, choice_value, chosen_label, player_height, plugin_icon, range_value,
    slider_fraction, slider_value, toggle_value,
};
use crate::theme::{ActiveTheme as _, font_size, radius};

impl CallView {
    /// One button for each plugin that supplies one, in plugin id order.
    pub(super) fn plugin_buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let buttons: Vec<_> = plugin_page::views(cx)
            .filter_map(|(id, view)| Some((id.to_owned(), view.button.clone()?)))
            .collect();
        buttons
            .into_iter()
            .map(|(plugin, button)| {
                let press = button.press;
                control_button(
                    gpui::SharedString::from(format!("bar-plugin-{plugin}")),
                    plugin_icon(&button.icon),
                    button.lit,
                    if button.lit {
                        Tone::Primary
                    } else {
                        Tone::Neutral
                    },
                    button.label,
                    cx,
                )
                .on_click(cx.listener(move |this, _, window, cx| match &press {
                    ButtonPress::Action(id) => {
                        plugin_page::press(plugin.clone(), id.clone(), None, cx).detach();
                    }
                    ButtonPress::Dialog(spec) => {
                        this.close_menu(cx);
                        let spec = spec.clone();
                        let dialog =
                            cx.new(|cx| PluginDialog::new(plugin.clone(), spec, window, cx));
                        cx.subscribe(&dialog, |this, _, _: &PluginDialogClosed, cx| {
                            this.plugin_dialog = None;
                            cx.notify();
                        })
                        .detach();
                        this.plugin_dialog = Some(dialog);
                        cx.notify();
                    }
                }))
                .into_any_element()
            })
            .collect()
    }

    /// The selected panel and every plugin's notices, including background ones.
    pub(super) fn plugin_panel(
        &mut self,
        window: &gpui::Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let several = plugin_page::views(cx).count() > 1;
        let toasts: Vec<_> = plugin_page::views(cx)
            .filter_map(|(id, view)| {
                let toast = view.toast.as_ref()?;
                Some(h_flex().justify_center().child(plugin_toast(
                    several.then_some(id),
                    toast,
                    cx,
                )))
            })
            .collect();
        let Some((plugin, panel)) = plugin_page::front(cx) else {
            plugin_page::hide_player(cx);
            return (!toasts.is_empty()).then(|| {
                v_flex()
                    .flex_none()
                    .gap(px(8.))
                    .pt(px(8.))
                    .children(toasts)
                    .into_any_element()
            });
        };
        let plugin = plugin.to_owned();
        let panel = panel.clone();
        let theme = cx.theme().clone();
        let presentation = current_presentation(&plugin, cx);
        if presentation != Some(Presentation::Embedded) || panel.page.is_none() {
            plugin_page::hide_player(cx);
        }
        let page = panel.page.as_ref().map(|_| match presentation {
            Some(Presentation::Embedded) => {
                let plugin = plugin.clone();
                div()
                    .relative()
                    .w_full()
                    .h(px(player_height(window.viewport_size().height.into())))
                    .rounded(radius::CONTROL)
                    .overflow_hidden()
                    .bg(gpui::black())
                    .child(
                        canvas(
                            |bounds, _, _| bounds,
                            move |bounds, _, window, cx| {
                                plugin_page::place(&plugin, bounds, window, cx)
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                    .into_any_element()
            }
            Some(Presentation::Browser) => browser_card(plugin.clone(), &panel, cx),
            None => div()
                .text_color(theme.danger)
                .child(diddy_i18n::t!("The plugin is not available right now."))
                .into_any_element(),
        });
        let error = panel.error.as_ref().map(|error| {
            let link = error.link.clone();
            h_flex()
                .gap(px(8.))
                .text_size(px(font_size::CAPTION))
                .text_color(theme.danger)
                .child(div().min_w_0().child(error.text.clone()))
                .children(link.map(|link| {
                    Button::new("plugin-error-link", link.label.clone())
                        .ghost()
                        .on_click(move |_, _, cx| plugin_page::open_link(&link.url, cx))
                }))
        });
        let controls =
            (!panel.controls.is_empty()).then(|| self.plugin_controls(&plugin, &panel, cx));
        let hint = (!panel.hint.is_empty()).then(|| {
            div()
                .text_size(px(font_size::CAPTION))
                .text_color(theme.muted_foreground)
                .child(panel.hint.clone())
        });
        Some(
            v_flex()
                .flex_none()
                .px(px(16.))
                .pt(px(12.))
                .gap(px(8.))
                .children(toasts)
                .child(
                    v_flex()
                        .id(gpui::SharedString::from(format!("plugin-panel-{plugin}")))
                        .gap(px(8.))
                        .p(px(10.))
                        .rounded(radius::CARD)
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.card)
                        .children(plugin_tabs(&plugin, cx))
                        .child(plugin_header(&plugin, &panel, cx))
                        .children(page)
                        .children(error)
                        .children(controls)
                        .children(hint),
                )
                .into_any_element(),
        )
    }

    /// The row under the page: volume sliders, then the choices and texts.
    fn plugin_controls(
        &self,
        plugin: &str,
        panel: &CallPanel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let mut volumes = Vec::new();
        let mut rest = Vec::new();
        for (index, control) in panel.controls.iter().enumerate() {
            match control {
                PanelControl::Volume(volume) => {
                    volumes.push(
                        self.plugin_volume(plugin, index, volume, cx)
                            .into_any_element(),
                    );
                }
                PanelControl::Choice(choice) => {
                    rest.extend(self.plugin_choice(plugin, index, choice, cx))
                }
                PanelControl::Text(text) => rest.push(div().child(text.clone()).into_any_element()),
            }
        }
        h_flex()
            .gap(px(12.))
            .flex_wrap()
            .children(volumes)
            .when(!rest.is_empty(), |el| {
                el.child(
                    h_flex()
                        .gap(px(8.))
                        .text_size(px(font_size::CAPTION))
                        .text_color(theme.muted_foreground)
                        .children(rest),
                )
            })
    }

    /// A mute button and a slider bound to the plugin's settings.
    fn plugin_volume(
        &self,
        plugin: &str,
        index: usize,
        control: &VolumeControl,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme().clone();
        let settings = plugin_page::settings(plugin, cx);
        let (value, min, max, step) =
            range_value(&settings, &control.setting).unwrap_or((0, 0, 100, 1));
        let muted = control
            .mute_setting
            .as_deref()
            .and_then(|mute| toggle_value(&settings, mute))
            .unwrap_or(false);
        let silent = muted || value <= min;
        let (hover, muted_bg) = (theme.list_hover, theme.danger.opacity(0.12));
        let mute = control.mute_setting.clone().map(|mute| {
            let plugin = plugin.to_owned();
            let (mute_tip, unmute_tip) =
                (control.mute_tooltip.clone(), control.unmute_tooltip.clone());
            div()
                .id(("plugin-mute", index))
                .flex_none()
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .when(silent, |el| el.bg(muted_bg))
                .hover(move |el| el.bg(hover))
                .tooltip(move |_, cx| {
                    Tooltip::text(
                        if muted {
                            unmute_tip.clone()
                        } else {
                            mute_tip.clone()
                        },
                        cx,
                    )
                })
                .child(
                    icon(
                        if silent {
                            Icon::VolumeMute
                        } else {
                            Icon::VolumeHigh
                        },
                        px(16.),
                    )
                    .color(if silent {
                        theme.danger
                    } else {
                        theme.foreground
                    }),
                )
                .on_click(move |_, _, cx| plugin_page::toggle(&plugin, &mute, cx))
        });
        let shown = if muted {
            0.
        } else {
            slider_fraction(value, min, max)
        };
        let tooltip = control.tooltip.clone();
        let (setting, mute_setting) = (control.setting.clone(), control.mute_setting.clone());
        let plugin = plugin.to_owned();
        let slider = div()
            .id(("plugin-volume", index))
            .relative()
            .flex_1()
            .min_w(px(100.))
            .max_w(px(260.))
            .h(px(16.))
            .flex()
            .items_center()
            .cursor_pointer()
            .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
            .child(
                div()
                    .relative()
                    .w_full()
                    .h(px(4.))
                    .rounded(px(2.))
                    .bg(theme.border)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .h_full()
                            .w(relative(shown))
                            .rounded(px(2.))
                            .bg(theme.primary),
                    ),
            )
            .child(
                canvas(
                    |bounds, _, _| bounds,
                    move |bounds, _, window, _| {
                        let at = move |x: Pixels| {
                            slider_value(
                                x.into(),
                                bounds.left().into(),
                                bounds.size.width.into(),
                                min,
                                max,
                                step,
                            )
                        };
                        let down_plugin = plugin.clone();
                        let (down_setting, down_mute) = (setting.clone(), mute_setting.clone());
                        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.button == MouseButton::Left
                                && bounds.contains(&event.position)
                            {
                                plugin_page::set_volume(
                                    &down_plugin,
                                    &down_setting,
                                    down_mute.as_deref(),
                                    at(event.position.x),
                                    cx,
                                );
                            }
                        });
                        let (move_setting, move_mute) = (setting.clone(), mute_setting.clone());
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Bubble
                                && event.pressed_button == Some(MouseButton::Left)
                                && bounds.contains(&event.position)
                            {
                                plugin_page::set_volume(
                                    &plugin,
                                    &move_setting,
                                    move_mute.as_deref(),
                                    at(event.position.x),
                                    cx,
                                );
                            }
                        });
                    },
                )
                .absolute()
                .size_full(),
            );
        h_flex()
            .flex_1()
            .min_w(px(160.))
            .gap(px(8.))
            .children(mute)
            .child(slider)
    }

    /// The caption and the button of a choice; the button opens its menu.
    fn plugin_choice(
        &self,
        plugin: &str,
        index: usize,
        control: &ChoiceControl,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let theme = cx.theme().clone();
        let Some((chosen, options)) =
            choice_value(&plugin_page::settings(plugin, cx), &control.setting)
        else {
            return Vec::new();
        };
        let choice = BarMenu::PluginChoice(plugin.to_owned(), index);
        let open = self.menu.as_ref().is_some_and(|(menu, _)| *menu == choice);
        let hover = theme.list_hover;
        let tooltip = control.tooltip.clone();
        let button = h_flex()
            .id(("plugin-choice", index))
            .h(px(28.))
            .px(px(10.))
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme.border)
            .cursor_pointer()
            .text_size(px(font_size::CAPTION))
            .text_color(theme.foreground)
            .when(open, |el| el.bg(hover))
            .hover(move |el| el.bg(hover))
            .tooltip(move |_, cx| Tooltip::text(tooltip.clone(), cx))
            .child(chosen_label(&chosen, &options))
            .child(icon(Icon::ChevronBottom, px(14.)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if this.menu.as_ref().is_some_and(|(menu, _)| *menu == choice) {
                    this.close_menu(cx);
                    return;
                }
                let mut position = event.position();
                position.y += px(18.);
                this.close_menu(cx);
                this.menu = Some((choice.clone(), position));
                cx.notify();
            }));
        let mut parts = Vec::new();
        if !control.caption.is_empty() {
            parts.push(div().child(control.caption.clone()).into_any_element());
        }
        parts.push(button.into_any_element());
        parts
    }

    /// The options of the choice control at `index` of the panel.
    pub(super) fn plugin_choice_menu(
        &mut self,
        plugin: &str,
        index: usize,
        position: gpui::Point<Pixels>,
        dismiss: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let setting = plugin_page::front(cx)
            .filter(|(id, _)| *id == plugin)
            .and_then(|(_, panel)| match panel.controls.get(index) {
                Some(PanelControl::Choice(choice)) => Some(choice.setting.clone()),
                _ => None,
            });
        let options = setting
            .as_ref()
            .and_then(|setting| choice_value(&plugin_page::settings(plugin, cx), setting));
        let rows: Vec<AnyElement> = match (setting, options) {
            (Some(setting), Some((chosen, options))) => options
                .into_iter()
                .enumerate()
                .map(|(row, (value, label))| {
                    let setting = setting.clone();
                    let plugin = plugin.to_owned();
                    let checked = value == chosen;
                    menu_row(
                        ("plugin-choice-option", row),
                        None,
                        label,
                        checked,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.close_menu(cx);
                        plugin_page::set_setting(
                            &plugin,
                            &setting,
                            diddy_plugins::SettingValue::Choice(value.clone()),
                            cx,
                        );
                    }))
                    .into_any_element()
                })
                .collect(),
            _ => Vec::new(),
        };
        popover(
            "plugin-choice-menu",
            position,
            Anchor::TopLeft,
            px(160.),
            cx,
            dismiss,
            v_flex().children(rows),
        )
    }
}

/// Keep the tabs in the same order as the buttons, even as the front changes.
fn plugin_tabs(front: &str, cx: &gpui::App) -> Option<AnyElement> {
    let panels: Vec<_> = plugin_page::views(cx)
        .filter_map(|(id, view)| Some((id, view.panel.as_ref()?)))
        .collect();
    if panels.len() < 2 {
        return None;
    }
    let theme = cx.theme();
    let hover = theme.list_hover;
    Some(
        h_flex()
            .flex_wrap()
            .gap(px(4.))
            .children(panels.into_iter().map(|(id, panel)| {
                let plugin = id.to_owned();
                h_flex()
                    .id(gpui::SharedString::from(format!("plugin-tab-{id}")))
                    .h(px(28.))
                    .max_w(px(200.))
                    .min_w_0()
                    .px(px(8.))
                    .gap(px(4.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .text_size(px(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .when(id == front, |el| {
                        el.bg(theme.primary.opacity(0.12)).text_color(theme.primary)
                    })
                    .hover(move |el| el.bg(hover))
                    .child(icon(plugin_icon(&panel.icon), px(14.)))
                    .child(div().min_w_0().truncate().child(panel.title.clone()))
                    .on_click(move |_, _, cx| plugin_page::select(&plugin, cx))
            }))
            .into_any_element(),
    )
}

/// The panel's title line: its icon and title, then its buttons and links.
fn plugin_header(plugin: &str, panel: &CallPanel, cx: &gpui::App) -> impl IntoElement + use<> {
    let theme = cx.theme().clone();
    h_flex()
        .gap(px(8.))
        .child(
            icon(plugin_icon(&panel.icon), px(18.))
                .filled(true)
                .color(theme.primary),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(font_size::BODY))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(panel.title.clone()),
        )
        .children(panel.actions.iter().enumerate().map(|(index, action)| {
            match action.clone() {
                PanelAction::Link(link) => Button::new(("plugin-link", index), link.label.clone())
                    .soft()
                    .before(icon(Icon::External, px(14.)))
                    .on_click(move |_, _, cx| plugin_page::open_link(&link.url, cx)),
                PanelAction::Button { id, label, danger } => {
                    let plugin = plugin.to_owned();
                    let button = Button::new(("plugin-action", index), label);
                    let button = if danger {
                        button.danger_soft()
                    } else {
                        button.soft()
                    };
                    button.on_click(move |_, _, cx| {
                        plugin_page::press(plugin.clone(), id.clone(), None, cx).detach();
                    })
                }
            }
        }))
}

fn plugin_toast(plugin: Option<&str>, toast: &CallToast, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .max_w(px(640.))
        .min_w_0()
        .gap(px(8.))
        .py(px(6.))
        .px(px(12.))
        .rounded_full()
        .border_1()
        .border_color(theme.border)
        .bg(theme.material)
        .text_size(px(font_size::CAPTION))
        .child(icon(Icon::Info, px(16.)))
        .children(plugin.map(|id| {
            div()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .child(id.to_owned())
        }))
        .child(div().min_w_0().truncate().child(toast.text.clone()))
        .into_any_element()
}

/// Where the page is not embedded: a card that opens it in the browser.
fn browser_card(plugin: String, panel: &CallPanel, cx: &gpui::App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .py(px(20.))
        .gap(px(10.))
        .items_center()
        .rounded(radius::CONTROL)
        .bg(theme.surface_variant)
        .child(icon(plugin_icon(&panel.icon), px(28.)).color(theme.muted_foreground))
        .child(
            div()
                .text_size(px(font_size::BODY))
                .font_weight(gpui::FontWeight::MEDIUM)
                .child(panel.browser_text.clone()),
        )
        .child(
            Button::new("plugin-open-page", panel.browser_button.clone())
                .primary()
                .before(icon(Icon::External, px(14.)))
                .on_click(move |_, _, cx| plugin_page::open_page(&plugin, cx)),
        )
        .into_any_element()
}
