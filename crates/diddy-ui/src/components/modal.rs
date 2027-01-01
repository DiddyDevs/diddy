use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FocusHandle, FontWeight, Hsla, IntoElement,
    KeyDownEvent, ParentElement, Pixels, RenderOnce, Role, ScrollHandle, SharedString, Stateful,
    Styled, Window, canvas, div, fill, hsla, linear_color_stop, linear_gradient, point, prelude::*,
    px, size,
};

use super::button::ClickHandler;
use super::motion::{self, From};
use super::sheet::{self, Pulled, SheetHandle, SheetParts};
use super::{Button, ButtonVariant, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::theme::{ActiveTheme, Theme, font_size, fs, radius};
use crate::views::phone;

/// Width of an [`Alert`].
const ALERT_WIDTH: Pixels = px(320.);

/// A button of a [`Modal`]'s footer, which makes it a pill: a [`Button`] or
/// one of the settings kit.
pub trait FooterButton {
    fn into_pill(self) -> AnyElement;

    /// The variant and press handler of a [`Button`], for Enter. Other
    /// footer buttons are never pressed by a key.
    fn key_press(&self) -> Option<(ButtonVariant, Option<ClickHandler>)> {
        None
    }
}

impl FooterButton for Button {
    fn into_pill(self) -> AnyElement {
        self.in_sheet().into_any_element()
    }

    fn key_press(&self) -> Option<(ButtonVariant, Option<ClickHandler>)> {
        Some((self.variant(), self.press_handler()))
    }
}

impl FooterButton for Stateful<Div> {
    fn into_pill(self) -> AnyElement {
        self.rounded_full().into_any_element()
    }
}

/// What a key pressed inside a dialog does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DialogKey {
    /// Escape: close the dialog or press its way out.
    Cancel,
    /// Enter: press the dialog's safe main action.
    Confirm,
    /// The key ends at the dialog, so the view behind it (a settings sheet,
    /// the composer's owner) does not act on it as well.
    Swallow,
    /// Not the dialog's business.
    Pass,
}

/// What `key` does in a dialog. A focused text field inside the dialog
/// answers Escape and Enter itself: its owner hears them as input events,
/// so the dialog only keeps them from reaching the views behind it.
///
/// Enter on a control the user walked to with Tab presses that control, not
/// the dialog's main action.
fn dialog_key(key: &str, modified: bool, in_text_input: bool, on_control: bool) -> DialogKey {
    match key {
        "escape" | "enter" if modified => DialogKey::Pass,
        "escape" | "enter" if in_text_input => DialogKey::Swallow,
        "enter" if on_control => DialogKey::Swallow,
        "escape" => DialogKey::Cancel,
        "enter" => DialogKey::Confirm,
        _ => DialogKey::Pass,
    }
}

/// Which of an [`Alert`]'s buttons (variant, can be pressed) Escape and Enter
/// press: Escape the last plain way out ("Cancel"), or the only button when
/// it destroys nothing ("OK"); Enter the first button when it is the
/// primary one. A destructive action is never pressed by a key.
fn alert_key_targets(buttons: &[(ButtonVariant, bool)]) -> (Option<usize>, Option<usize>) {
    let way_out = buttons
        .iter()
        .rposition(|(variant, _)| {
            matches!(variant, ButtonVariant::Secondary | ButtonVariant::Ghost)
        })
        .or_else(|| match buttons {
            [(variant, _)] if !is_destructive(*variant) => Some(0),
            _ => None,
        });
    let confirm = match buttons.first() {
        Some((ButtonVariant::Primary, _)) => Some(0),
        _ => None,
    };
    let pressable = |ix: Option<usize>| ix.filter(|ix| buttons[*ix].1);
    (pressable(way_out), pressable(confirm))
}

/// The footer button of a [`Modal`] that Enter presses: the one primary
/// button. None with two primaries (which one?) or a disabled one.
fn modal_confirm_target(buttons: &[(ButtonVariant, bool)]) -> Option<usize> {
    let mut primaries = buttons
        .iter()
        .enumerate()
        .filter(|(_, (variant, _))| *variant == ButtonVariant::Primary);
    match (primaries.next(), primaries.next()) {
        (Some((ix, (_, true))), None) => Some(ix),
        _ => None,
    }
}

fn is_destructive(variant: ButtonVariant) -> bool {
    matches!(variant, ButtonVariant::Danger | ButtonVariant::DangerSoft)
}

/// The keyboard focus of an open dialog, kept as element state, so it goes
/// with the dialog.
struct DialogFocus {
    handle: FocusHandle,
    /// What had the focus before the dialog took it (often the composer),
    /// given back when the dialog closes.
    previous: Option<FocusHandle>,
}

impl DialogFocus {
    /// Takes the focus once the dialog is drawn, unless its owner already put
    /// it into one of the dialog's fields, so keys reach the dialog and not
    /// the view behind it.
    fn new(window: &mut Window, cx: &mut gpui::Context<Self>) -> Self {
        super::cover_tooltips(window);
        let handle = cx.focus_handle();
        let window_handle = window.window_handle();
        cx.on_release(move |this: &mut Self, cx| {
            let Some(previous) = this.previous.take() else {
                return;
            };
            cx.defer(move |cx| {
                window_handle
                    .update(cx, |_, window, cx| {
                        // Only when the focus went with the dialog: not when
                        // the next dialog or a click took it.
                        let lost = window
                            .focused(cx)
                            .is_none_or(|focused| !focused.is_rendered(window));
                        if lost {
                            window.focus(&previous, cx);
                        }
                    })
                    .ok();
            });
        })
        .detach();
        let this = cx.entity().downgrade();
        let take = handle.clone();
        window.defer(cx, move |window, cx| {
            if take.contains_focused(window, cx) {
                return;
            }
            let previous = window.focused(cx);
            this.update(cx, |this, _| this.previous = previous).ok();
            window.focus(&take, cx);
        });
        Self {
            handle,
            previous: None,
        }
    }
}

/// The focus handle of the dialog `id`, taking the focus when it opens.
fn dialog_focus(id: &ElementId, window: &mut Window, cx: &mut App) -> FocusHandle {
    let key = ElementId::NamedChild(Arc::new(id.clone()), "dialog-focus".into());
    window
        .use_keyed_state(key, cx, DialogFocus::new)
        .read(cx)
        .handle
        .clone()
}

/// Gives an overlay that is not a [`Modal`] (a viewer) a dialog's keyboard
/// handling: it takes the focus when it opens, and Escape calls `close`.
pub fn close_on_escape(
    element: Stateful<Div>,
    id: &ElementId,
    close: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) -> Stateful<Div> {
    let focus = dialog_focus(id, window, cx);
    let cancel: ClickHandler = Rc::new(move |_, window, cx| close(window, cx));
    on_dialog_keys(element, &focus, Vec::new(), Some(cancel), None)
}

/// Escape and Enter inside a dialog: `cancel` and `confirm` when they are
/// set, and neither reaches the views behind the dialog.
///
/// `parts` are the focus handles around the pieces of a sheet's body: they only
/// tell where the keyboard is, so Enter is not "on a control" while one of
/// them has the focus itself.
fn on_dialog_keys(
    element: Stateful<Div>,
    focus: &FocusHandle,
    parts: Vec<FocusHandle>,
    cancel: Option<ClickHandler>,
    confirm: Option<ClickHandler>,
) -> Stateful<Div> {
    let dialog = focus.clone();
    focus::trap(element, focus).track_focus(focus).on_key_down(
        move |event: &KeyDownEvent, window, cx| {
            let in_text_input = window
                .context_stack()
                .iter()
                .any(|context| context.contains(super::text_input::CONTEXT));
            let modifiers = &event.keystroke.modifiers;
            let modified =
                modifiers.control || modifiers.platform || modifiers.alt || modifiers.shift;
            let on_control = !dialog.is_focused(window)
                && dialog.contains_focused(window, cx)
                && !parts.iter().any(|part| part.is_focused(window));
            let handler =
                match dialog_key(&event.keystroke.key, modified, in_text_input, on_control) {
                    DialogKey::Pass => return,
                    DialogKey::Swallow => None,
                    DialogKey::Cancel => cancel.as_ref(),
                    DialogKey::Confirm => confirm.as_ref(),
                };
            cx.stop_propagation();
            if let Some(handler) = handler {
                handler(&ClickEvent::default(), window, cx);
            }
        },
    )
}

/// How tall the fade over the end of a scrolled body is.
const FADE: f32 = 28.;

/// Whether a body scrolled to `offset` (zero or negative) of at most `max` has
/// more content below what is on screen.
fn more_below(offset: f32, max: f32) -> bool {
    max + offset > 0.5
}

/// Where a sheet's body is scrolled to and where its keyboard is, kept as
/// element state, so it goes with the dialog.
#[derive(Default)]
struct BodyScroll {
    scroll: ScrollHandle,
    /// One handle around every piece of the body.
    parts: Vec<FocusHandle>,
    /// What had the focus when the body last looked.
    focused: Option<FocusHandle>,
}

impl BodyScroll {
    /// Brings the piece with the focused control on screen after Tab moved
    /// the focus to it.
    fn follow_focus(&mut self, window: &mut Window, cx: &mut App) {
        let focused = window.focused(cx);
        if focused == self.focused {
            return;
        }
        self.focused = focused;
        if !window.last_input_was_keyboard() {
            return;
        }
        if let Some(part) = self
            .parts
            .iter()
            .position(|part| part.contains_focused(window, cx))
        {
            self.scroll.scroll_to_item(part);
        }
    }
}

/// The body of a sheet or alert: scrolls between what is above and below it
/// when the window is too short and follows the keyboard. A hairline shows
/// where content is scrolled out, with a fade to `surface`, the colour it lies
/// on, while more follows.
fn scroll_body(
    id: &ElementId,
    content: Vec<AnyElement>,
    frame: impl FnOnce(Stateful<Div>) -> Stateful<Div>,
    surface: Hsla,
    theme: &Theme,
    window: &mut Window,
    cx: &mut App,
) -> (Div, Vec<FocusHandle>, ScrollHandle) {
    let key = ElementId::NamedChild(Arc::new(id.clone()), "dialog-body".into());
    let state = window.use_keyed_state(key, cx, |_, _| BodyScroll::default());
    let count = content.len();
    let (scroll, parts) = state.update(cx, |state, cx| {
        state.parts.resize_with(count, || cx.focus_handle());
        state.follow_focus(window, cx);
        (state.scroll.clone(), state.parts.clone())
    });
    let pieces = content
        .into_iter()
        .zip(&parts)
        .map(|(piece, part)| v_flex().flex_none().track_focus(part).child(piece));
    let body = frame(
        v_flex()
            .id("dialog-body")
            .flex_shrink(1.)
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .track_scroll(&scroll)
            .children(pieces),
    );
    let line = theme.border;
    let watched = scroll.clone();
    let edges = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            // Painted after the body is laid out, so it is never a frame late.
            let offset = f32::from(watched.offset().y);
            let hairline = |top: Pixels| {
                fill(
                    gpui::Bounds::new(point(bounds.left(), top), size(bounds.size.width, px(1.))),
                    line,
                )
            };
            if offset < -0.5 {
                window.paint_quad(hairline(bounds.top()));
            }
            if more_below(offset, f32::from(watched.max_offset().y)) {
                let end = bounds.bottom() - px(FADE);
                window.paint_quad(fill(
                    gpui::Bounds::new(point(bounds.left(), end), size(bounds.size.width, px(FADE))),
                    linear_gradient(
                        180.,
                        linear_color_stop(surface.opacity(0.), 0.),
                        linear_color_stop(surface, 1.),
                    ),
                ));
                window.paint_quad(hairline(bounds.bottom() - px(1.)));
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    let wrapper = v_flex()
        .relative()
        .flex_shrink(1.)
        .min_h_0()
        .child(body)
        .child(edges);
    (wrapper, parts, scroll)
}

/// The error of a sheet, between its body and its buttons. A long one, such as
/// a line for each of many people, scrolls by itself.
fn error_part(error: SharedString, size: f32, has_footer: bool, theme: &Theme) -> AnyElement {
    div()
        .id("dialog-error")
        .flex_none()
        .max_h(fs(120.))
        .overflow_y_scroll()
        .pt(px(8.))
        .px(px(20.))
        .pb(px(if has_footer { 0. } else { 20. }))
        .text_size(fs(size))
        .text_color(theme.danger)
        .child(error)
        .into_any_element()
}

/// A sheet: a header with the title and a round close button, the body and a
/// row of pill buttons.
///
/// Fills its parent, which must be the positioned root of the window, so it
/// is meant to be the last child of the view that owns the dialog. The
/// backdrop swallows mouse input; closing is left to the buttons so a stray
/// click cannot dismiss a dialog that shows a one-time secret.
///
/// The sheet takes the keyboard focus when it opens (unless one of its fields
/// has it): Escape does what the close button does, Enter presses the one
/// primary footer [`Button`]. The body scrolls between the fixed header and
/// footer when the window is too short for it; Tab scrolls to the control it
/// reaches, one child of the sheet at a time, so give long forms one child per
/// field.
#[derive(IntoElement)]
pub struct Modal {
    id: ElementId,
    title: SharedString,
    width: Pixels,
    body: Vec<AnyElement>,
    error: Option<SharedString>,
    footer: Vec<AnyElement>,
    /// Which of the footer's buttons only close the dialog.
    dismissals: Vec<usize>,
    /// Per footer button: its variant and press handler, for Enter.
    footer_keys: Vec<(ButtonVariant, Option<ClickHandler>)>,
    on_close: Option<ClickHandler>,
    on_escape: Option<ClickHandler>,
    ignore_keys: bool,
    click_to_confirm: bool,
}

impl Modal {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            width: px(440.),
            body: Vec::new(),
            error: None,
            footer: Vec::new(),
            dismissals: Vec::new(),
            footer_keys: Vec::new(),
            on_close: None,
            on_escape: None,
            ignore_keys: false,
            click_to_confirm: false,
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    /// Why the last press of a button did not work, in red above the buttons.
    /// It stays in view while the body scrolls: at the end of a long form it
    /// would show up below the fold, as if nothing had happened.
    pub fn error(mut self, error: Option<SharedString>) -> Self {
        self.error = error;
        self
    }

    /// Buttons, right-aligned below the body.
    pub fn footer(mut self, button: impl FooterButton) -> Self {
        if let Some(press) = button.key_press() {
            self.footer_keys.push(press);
        }
        self.footer.push(button.into_pill());
        self
    }

    /// A footer button that does no more than the round close button, such as "Cancel". A
    /// phone, which has that button at the top of the sheet, leaves it out.
    pub fn dismiss_button(mut self, button: impl FooterButton) -> Self {
        self.dismissals.push(self.footer.len());
        self.footer(button)
    }

    /// Shows the round close button in the header, which Escape presses too.
    /// Leave it out for a dialog that must be answered with one of its
    /// buttons.
    pub fn on_close(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    /// What Escape does in a dialog without a close button, such as its
    /// Cancel. Overrides [`Self::on_close`] for the key.
    pub fn on_escape(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_escape = Some(Rc::new(handler));
        self
    }

    /// Neither Escape nor Enter answers the dialog, for one that must be
    /// answered with a click, such as one showing a one-time secret or
    /// asking to confirm a security check. The keys still stop here.
    pub fn ignore_keys(mut self) -> Self {
        self.ignore_keys = true;
        self
    }

    /// Enter does not press the primary button, for a confirmation that must
    /// be a deliberate click, such as "They match"; Escape still closes.
    pub fn click_to_confirm(mut self) -> Self {
        self.click_to_confirm = true;
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::plugin_page::cover();
        let theme = cx.theme().clone();
        let phone = crate::state::on_phone(cx);
        let focus = dialog_focus(&self.id, window, cx);
        let (cancel, confirm) = if self.ignore_keys {
            (None, None)
        } else {
            let pressable: Vec<_> = self
                .footer_keys
                .iter()
                .map(|(variant, handler)| (*variant, handler.is_some()))
                .collect();
            let confirm = modal_confirm_target(&pressable)
                .filter(|_| !self.click_to_confirm)
                .and_then(|ix| self.footer_keys[ix].1.clone());
            (
                self.on_escape.clone().or_else(|| self.on_close.clone()),
                confirm,
            )
        };
        if phone {
            return self.on_phone(focus, cancel, confirm, window, cx);
        }
        let header = h_flex()
            .flex_none()
            .min_h(px(52.))
            .pt(px(12.))
            .pb(px(8.))
            .pl(px(20.))
            .pr(px(12.))
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(fs(font_size::HEADLINE))
                    .line_height(fs(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .children(self.on_close.map(|on_close| close_button(&theme, on_close)));
        let has_footer = !self.footer.is_empty();
        let ends = has_footer || self.error.is_some();
        let error = self
            .error
            .map(|error| error_part(error, 14., has_footer, &theme));
        let footer = has_footer.then(|| {
            h_flex()
                .flex_wrap()
                .justify_end()
                .flex_none()
                .gap(px(8.))
                .pt(px(16.))
                .px(px(20.))
                .pb(px(20.))
                .children(self.footer)
        });
        let (body, parts, _) = scroll_body(
            &self.id,
            self.body,
            |body| {
                body.gap(px(12.))
                    .text_sm()
                    .pt(px(8.))
                    .px(px(20.))
                    .pb(px(if ends { 8. } else { 20. }))
            },
            theme.menu,
            &theme,
            window,
            cx,
        );
        let card = surface(&theme);
        // On the element that takes the focus, so that opening the dialog is announced.
        let backdrop = backdrop(self.id, &theme)
            .role(Role::Dialog)
            .aria_label(self.title);
        on_dialog_keys(backdrop, &focus, parts, cancel, confirm)
            .child(motion::appear(
                card.w(self.width)
                    .child(header)
                    .child(body)
                    .children(error)
                    .children(footer),
                "dialog-appears",
                motion::CALM,
                From::Below,
            ))
            .into_any_element()
    }
}

impl Modal {
    /// The sheet of a phone: as wide as the screen, with a title that may take several lines and
    /// the buttons one above the other, the main one on top.
    fn on_phone(
        self,
        focus: FocusHandle,
        cancel: Option<ClickHandler>,
        confirm: Option<ClickHandler>,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let handle = SheetHandle::new(&self.id, window, cx);
        let close: Option<sheet::Close> = self.on_close.map(|on_close| {
            Rc::new(move |window: &mut Window, cx: &mut App| {
                on_close(&ClickEvent::default(), window, cx)
            }) as _
        });
        let header = h_flex()
            .flex_none()
            .px(px(12.))
            .pb(px(12.))
            .gap(px(4.))
            .when(close.is_some(), |el| el.child(div().flex_none().w(px(44.))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_center()
                    .line_clamp(3)
                    .text_size(fs(16.))
                    .line_height(fs(21.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .children(close.clone().map(|close| {
                let handle = handle.clone();
                close_button(
                    &theme,
                    Rc::new(move |_, _, cx| handle.close(close.clone(), cx)),
                )
            }));
        let mut buttons = self.footer;
        if close.is_some() {
            let dismissals = self.dismissals;
            let mut place = 0;
            buttons.retain(|_| {
                place += 1;
                !dismissals.contains(&(place - 1))
            });
        }
        let has_footer = !buttons.is_empty();
        let ends = has_footer || self.error.is_some();
        let error = self
            .error
            .map(|error| error_part(error, font_size::BODY, has_footer, &theme));
        let footer = has_footer.then(|| {
            let row = div()
                .flex()
                .flex_none()
                .gap(px(8.))
                .pt(px(12.))
                .px(px(20.))
                .pb(px(12.));
            if crate::views::phone::on_its_side(window) {
                // Beside each other, the main one at the end: there is no height to give away.
                return row
                    .children(
                        buttons
                            .into_iter()
                            .map(|button| v_flex().flex_1().min_w_0().child(button)),
                    )
                    .into_any_element();
            }
            row.flex_col_reverse()
                .items_stretch()
                .children(buttons)
                .into_any_element()
        });
        let (body, parts, scroll) = scroll_body(
            &self.id,
            self.body,
            |body| {
                body.gap(px(16.))
                    .text_size(fs(font_size::BODY))
                    .pt(px(4.))
                    .px(px(20.))
                    .pb(px(if ends { 8. } else { 20. }))
            },
            theme.surface_variant,
            &theme,
            window,
            cx,
        );
        let children = [header.into_any_element(), body.into_any_element()]
            .into_iter()
            .chain(error)
            .chain(footer)
            .collect();
        let sheet = sheet::sheet(
            div().id(self.id),
            SheetParts {
                handle,
                pulled: Pulled::AtStart(scroll),
                close,
                // A stray tap must not take away what was typed.
                outside: false,
                full: false,
                above: None,
                background: theme.surface_variant,
                grabber_on_top: false,
                floating: false,
                children,
            },
            window,
            cx,
        );
        let sheet = sheet.role(Role::Dialog).aria_label(self.title);
        on_dialog_keys(sheet, &focus, parts, cancel, confirm).into_any_element()
    }
}

/// A narrow confirmation, as a macOS alert: the app logo, a title, a line of
/// text and full-width buttons below each other.
///
/// Children are extra content between the text and the buttons, such as a
/// warning or an input. Placed like a [`Modal`].
#[derive(IntoElement)]
pub struct Alert {
    id: ElementId,
    title: SharedString,
    text: Option<SharedString>,
    content: Vec<AnyElement>,
    buttons: Vec<Button>,
    ignore_keys: bool,
    from_below: bool,
}

impl Alert {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            text: None,
            content: Vec::new(),
            buttons: Vec::new(),
            ignore_keys: false,
            from_below: false,
        }
    }

    /// Neither Escape nor Enter presses a button, as [`Modal::ignore_keys`].
    pub fn ignore_keys(mut self) -> Self {
        self.ignore_keys = true;
        self
    }

    /// On a phone it lies at the bottom edge, as the system asks about something the user has
    /// just chosen to do.
    pub fn from_below(mut self) -> Self {
        self.from_below = true;
        self
    }

    /// The centred explanation under the title.
    pub fn text(mut self, text: impl Into<SharedString>) -> Self {
        self.text = Some(text.into());
        self
    }

    /// Adds a button below the earlier ones, so the main action comes first
    /// and "Cancel" last. Its variant says what it is: [`Button::primary`],
    /// [`Button::danger`] for destroying something, [`Button::secondary`]
    /// for the plain way out.
    ///
    /// The alert takes the keyboard focus when it opens: Escape presses the
    /// way out, Enter a primary first button; a danger one only a click.
    pub fn button(mut self, button: Button) -> Self {
        self.buttons.push(button);
        self
    }
}

impl ParentElement for Alert {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.content.extend(elements);
    }
}

impl RenderOnce for Alert {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::plugin_page::cover();
        let theme = cx.theme().clone();
        let focus = dialog_focus(&self.id, window, cx);
        let (cancel, confirm) = if self.ignore_keys {
            (None, None)
        } else {
            let pressable: Vec<_> = self
                .buttons
                .iter()
                .map(|button| (button.variant(), button.press_handler().is_some()))
                .collect();
            let (cancel, confirm) = alert_key_targets(&pressable);
            let handler = |ix: Option<usize>| ix.and_then(|ix| self.buttons[ix].press_handler());
            (handler(cancel), handler(confirm))
        };
        let heading = v_flex()
            .gap(px(12.))
            // An alert of macOS shows whose it is, one of iOS does not.
            .when(!crate::state::on_phone(cx), |el| {
                el.child(
                    h_flex()
                        .flex_none()
                        .justify_center()
                        .child(crate::theme::img(crate::assets::APP_ICON).size(px(64.))),
                )
            })
            .child(
                div()
                    .text_size(fs(font_size::CALLOUT))
                    .line_height(fs(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .children(self.text.map(|text| {
                div()
                    .text_size(fs(font_size::BODY))
                    .line_height(fs(18.))
                    .text_color(theme.foreground.opacity(0.75))
                    .child(text)
            }));
        let content = std::iter::once(heading.into_any_element())
            .chain(self.content.into_iter().map(|extra| {
                v_flex()
                    .text_sm()
                    .text_left()
                    .child(extra)
                    .into_any_element()
            }))
            .collect();
        let (body, parts, _) = scroll_body(
            &self.id,
            content,
            |body| body.gap(px(12.)).px(px(20.)),
            theme.menu,
            &theme,
            window,
            cx,
        );
        // Clear of what the keyboard and the notch of a phone cover.
        let covered = crate::views::phone::insets();
        let backdrop = backdrop(self.id, &theme)
            .role(Role::AlertDialog)
            .aria_label(self.title)
            .pt(px(16.) + covered.top)
            .pb(px(16.) + covered.bottom);
        let at_the_bottom = self.from_below && crate::state::on_phone(cx);
        let backdrop = backdrop.when(at_the_bottom, |el| el.items_end());
        on_dialog_keys(backdrop, &focus, parts, cancel, confirm).child(motion::appear(
            surface(&theme)
                .map(|el| {
                    if at_the_bottom {
                        el.w_full().max_w(px(sheet::WIDEST))
                    } else {
                        el.w(ALERT_WIDTH)
                    }
                })
                .pt(px(24.))
                .pb(px(20.))
                .text_center()
                .child(body)
                .child(
                    v_flex()
                        .flex_none()
                        .gap(px(8.))
                        .pt(px(20.))
                        .px(px(20.))
                        .children(self.buttons.into_iter().map(Button::in_sheet)),
                ),
            "dialog-appears",
            motion::CALM,
            From::Below,
        ))
    }
}

fn backdrop(id: ElementId, theme: &Theme) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        // Keeps the card off the window's edges when it is as tall as the window.
        .p(px(16.))
        .occlude()
        .child(phone::dim(hsla(
            0.,
            0.,
            0.,
            if theme.dark { 0.55 } else { 0.3 },
        )))
}

/// The rounded card of a sheet or alert.
fn surface(theme: &Theme) -> Div {
    v_flex()
        .max_w_full()
        .max_h_full()
        .map(|el| {
            if theme.cell.is_some() {
                el.rounded(px(sheet::CORNER))
            } else {
                el.rounded(radius::SHEET)
                    .border_1()
                    .border_color(theme.border)
            }
        })
        .bg(theme.menu)
        .text_color(theme.foreground)
        .shadow(theme.shadow_3())
}

fn close_button(theme: &Theme, on_close: ClickHandler) -> impl IntoElement + use<> {
    let hover = theme.foreground.opacity(0.14);
    let button = div()
        .id("sheet-close")
        .role(Role::Button)
        .aria_label(diddy_i18n::t!("Close"))
        .flex_none()
        .size(px(if theme.cell.is_some() { 44. } else { 32. }))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .child(
            h_flex()
                .size(px(32.))
                .rounded_full()
                .justify_center()
                .bg(theme.list_hover)
                .child(icon(Icon::Cross, px(14.))),
        );
    focus::control(button, theme)
        .cursor_pointer()
        .hover(move |el| el.bg(hover))
        .on_click(move |event, window, cx| {
            cx.stop_propagation();
            on_close(event, window, cx)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ButtonVariant::*;

    #[test]
    fn the_footer_marks_content_that_follows() {
        assert!(!more_below(0., 0.));
        assert!(more_below(0., 120.));
        assert!(more_below(-60., 120.));
        assert!(!more_below(-120., 120.));
        // Rounding leftovers are not content.
        assert!(!more_below(-119.8, 120.));
    }

    #[test]
    fn escape_and_enter_belong_to_a_focused_text_field() {
        assert_eq!(dialog_key("escape", false, false, false), DialogKey::Cancel);
        assert_eq!(dialog_key("enter", false, false, false), DialogKey::Confirm);
        // The field's owner answers them; the views behind the dialog do not.
        assert_eq!(dialog_key("escape", false, true, false), DialogKey::Swallow);
        assert_eq!(dialog_key("enter", false, true, false), DialogKey::Swallow);
        // Shortcuts and other keys are not the dialog's.
        assert_eq!(dialog_key("enter", true, false, false), DialogKey::Pass);
        assert_eq!(dialog_key("escape", true, false, false), DialogKey::Pass);
        assert_eq!(dialog_key("a", false, false, false), DialogKey::Pass);
        assert_eq!(dialog_key("space", false, false, false), DialogKey::Pass);
        // On a button reached with Tab, Enter presses that one.
        assert_eq!(dialog_key("enter", false, false, true), DialogKey::Swallow);
        assert_eq!(dialog_key("escape", false, false, true), DialogKey::Cancel);
    }

    #[test]
    fn escape_cancels_and_enter_never_destroys_in_an_alert() {
        // Leave / Cancel: Escape cancels, Enter does nothing.
        assert_eq!(
            alert_key_targets(&[(Danger, true), (Secondary, true)]),
            (Some(1), None)
        );
        // Save / Discard / Cancel.
        assert_eq!(
            alert_key_targets(&[(Primary, true), (DangerSoft, true), (Ghost, true)]),
            (Some(2), Some(0))
        );
        // A lone "OK" is both.
        assert_eq!(alert_key_targets(&[(Primary, true)]), (Some(0), Some(0)));
        // A lone destructive button is neither.
        assert_eq!(alert_key_targets(&[(Danger, true)]), (None, None));
        // A busy or disabled button is not pressed.
        assert_eq!(
            alert_key_targets(&[(Primary, false), (Secondary, true)]),
            (Some(1), None)
        );
        assert_eq!(alert_key_targets(&[]), (None, None));
    }

    #[test]
    fn enter_presses_the_one_enabled_primary_of_a_sheet() {
        assert_eq!(
            modal_confirm_target(&[(Secondary, true), (Primary, true)]),
            Some(1)
        );
        assert_eq!(
            modal_confirm_target(&[(Secondary, true), (Primary, false)]),
            None
        );
        assert_eq!(
            modal_confirm_target(&[(Secondary, true), (Danger, true)]),
            None
        );
        assert_eq!(
            modal_confirm_target(&[(Primary, true), (Primary, true)]),
            None
        );
        assert_eq!(modal_confirm_target(&[]), None);
    }
}
