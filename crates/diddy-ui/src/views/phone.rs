//! What a phone needs beyond the narrow layout (see [`crate::phone_model`]): bars that keep clear
//! of the notch, a way back, and a long press for what the right mouse button does. The look is
//! that of the previous client's app for iPhone (`ios/Diddy` there).

pub(crate) mod glass;
mod swipe;
mod system_bar;
mod tabs;
mod taps;
mod you;

pub use swipe::{Swipes, hear_swipes, scrolls_sideways, swipeable};
pub use system_bar::system_bar;
pub use tabs::{choose_tab, count_badge, floating, no_spaces, server_rail, tab_bar_room};
pub use taps::{back_button_area, moves, patient};
pub use you::YouView;

use std::cell::Cell;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, BackGestureEvent, BoxShadow, ClickEvent, Context, DispatchPhase, Div, Edges,
    FontWeight, Hsla, LongPressEvent, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    PlatformInput, ScrollEvent, ScrollSource, SharedString, TouchPhase, Window, canvas, div, point,
    px, relative,
};

use crate::components::{IconButton, IconButtonSize, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::phone_model::pan::Pan;
use crate::theme::Theme;
use crate::views::DiddyRoot;

/// How dark a screen gets under the one that covers it.
pub const SHADE: f32 = 0.25;

/// What the notch and the home indicator cover, or the keyboard while it is there. A phone's
/// screens go to the edges of the display, and each keeps what one reads and presses clear of
/// these; zero everywhere else, where the window does so for all.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Insets {
    pub top: Pixels,
    pub bottom: Pixels,
    pub keyboard: bool,
}

thread_local! {
    static INSETS: Cell<Insets> = const {
        Cell::new(Insets { top: px(0.), bottom: px(0.), keyboard: false })
    };
}

pub fn insets() -> Insets {
    INSETS.get()
}

thread_local! {
    static OUTSIDE: Cell<Edges<Pixels>> = Cell::default();
}

/// How wide a screen of a phone is: the window without what the notch covers of a phone on its
/// side.
pub fn width(window: &Window) -> Pixels {
    let outside = OUTSIDE.get();
    window.viewport_size().width - outside.left - outside.right
}

/// The width of what fills the screen of a phone; `None` elsewhere.
pub fn screen_width(window: &Window, cx: &App) -> Option<Pixels> {
    crate::state::on_phone(cx).then(|| width(window))
}

/// Whether this is a phone on its side, with little height for bars.
pub fn on_its_side(window: &Window) -> bool {
    let size = window.viewport_size();
    crate::phone_model::is_on_its_side(size.width.into(), size.height.into())
}

/// Dims all of the window, the first child of what covers the app: the edges that the window keeps
/// clear of on a tablet as well.
pub fn dim(color: Hsla) -> Div {
    let outside = OUTSIDE.get();
    div()
        .absolute()
        .top(-outside.top)
        .right(-outside.right)
        .bottom(-outside.bottom)
        .left(-outside.left)
        .bg(color)
}

/// What the home indicator covers of something that ends above the keyboard anyway.
pub fn home_indicator() -> Pixels {
    let insets = insets();
    if insets.keyboard {
        px(0.)
    } else {
        insets.bottom
    }
}

thread_local! {
    static LAYERS: Cell<u64> = const { Cell::new(0) };
    static PAN: Cell<Pan> = Cell::default();
}

/// Grows whenever something is laid over the screen or goes away, see [`Pan`].
pub fn layers() -> u64 {
    LAYERS.get()
}

pub(crate) fn layers_changed() {
    LAYERS.set(LAYERS.get() + 1);
}

/// Keeps what is left of a pan from what shows up under it. Has to be drawn before everything
/// that listens to scrolling: capture listeners run in the order they were painted. Also hears of
/// taps while something glides.
pub fn follow_pans() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            taps::follow(window);
            window.on_mouse_event(|event: &ScrollEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || event.source != ScrollSource::Touch {
                    return;
                }
                let mut pan = PAN.get();
                let goes_on = pan.step(event.touch_phase, layers());
                PAN.set(pan);
                if !goes_on {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

thread_local! {
    /// The room beside the avatar in the messages of a phone; `None` elsewhere.
    static MESSAGE_WIDTH: Cell<Option<f32>> = const { Cell::new(None) };
}

/// `width` as far as a message has it: a phone is narrower than the widest pictures and cards.
pub fn in_message(width: f32) -> f32 {
    MESSAGE_WIDTH.get().map_or(width, |most| width.min(most))
}

/// What the screens keep clear of from this frame on, and what the window does so for all of them.
pub(super) fn set_insets(insets: Insets, outside: Edges<Pixels>, phone: bool, window: &mut Window) {
    let width = (window.viewport_size().width - outside.left - outside.right).into();
    let scale = f32::from(window.rem_size()) / 16.;
    let most = phone.then(|| crate::timeline_model::phone_message_width(width, scale));
    let moved = MESSAGE_WIDTH.replace(most) != most;
    let grown = OUTSIDE.replace(outside) != outside;
    if INSETS.replace(insets) != insets || moved || grown {
        // Views that are kept from the last frame would not notice.
        window.refresh();
    }
}

#[cfg(feature = "test-control")]
thread_local! {
    static PRETENDED: Cell<Option<(Edges<f32>, f32)>> = const { Cell::new(None) };
}

/// Lets the headless display of a test have a notch, a home indicator and a keyboard.
#[cfg(feature = "test-control")]
pub fn pretend_insets(covered: Edges<f32>, keyboard: f32) {
    PRETENDED.set(Some((covered, keyboard)));
}

/// What the system says is covered.
pub(super) fn covered(window: &Window) -> Edges<Pixels> {
    #[cfg(feature = "test-control")]
    if let Some((covered, keyboard)) = PRETENDED.get() {
        return Edges {
            top: px(covered.top),
            right: px(covered.right),
            bottom: px(covered.bottom.max(keyboard)),
            left: px(covered.left),
        };
    }
    window.insets().effective()
}

/// Whether the keyboard is what covers the bottom.
pub(super) fn keyboard_shown(window: &Window) -> bool {
    #[cfg(feature = "test-control")]
    if let Some((_, keyboard)) = PRETENDED.get() {
        return keyboard > 0.;
    }
    window.insets().ime.bottom > px(0.)
}

/// How many sheets and menus wait for an answer.
pub fn sheets_open() -> usize {
    crate::components::sheet::open()
}

/// Whether any does.
pub fn is_covered() -> bool {
    sheets_open() > 0
}

/// A screen `left` of its place, as a share of the width.
pub fn layer(left: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .left(relative(left))
        .size_full()
        .flex()
}

/// The edge of a screen that slides over another.
pub fn edge(layer: Div) -> Div {
    layer.shadow(vec![BoxShadow {
        color: gpui::black().opacity(0.25),
        offset: point(px(-2.), px(0.)),
        blur_radius: px(16.),
        spread_radius: px(0.),
        inset: false,
    }])
}

/// Hears the swipe from the left edge wherever it starts. An element would not do: what lies
/// over it at the edge, such as the screen itself, would keep the swipe from it.
pub fn hear_back_gesture(
    listener: impl Fn(&BackGestureEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            window.on_mouse_event(move |event: &BackGestureEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble {
                    let phase = taps::slipped(event, window);
                    listener(
                        &BackGestureEvent {
                            phase,
                            ..event.clone()
                        },
                        window,
                        cx,
                    );
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// How high the bars over a room and over the other screens are.
pub const BAR: f32 = 54.;
/// Before the first button of a bar and after the last.
pub const BAR_MARGIN: f32 = 6.;

/// The search field keeps its shape when it becomes editable.
pub fn search_field(theme: &Theme) -> Div {
    h_flex()
        .h(px(crate::phone_model::TOUCH_TARGET))
        .pl(px(14.))
        .gap(px(8.))
        .rounded_full()
        .bg(theme.foreground.opacity(0.075))
        .text_size(px(17.))
        .text_color(theme.muted_foreground)
        .child(icon(Icon::Search, px(18.)))
}

/// The bar over a screen that goes back: its title beside the arrow, and what one does there at
/// the end.
pub fn nav_bar(
    title: impl Into<SharedString>,
    actions: Vec<AnyElement>,
    background: Hsla,
    theme: &Theme,
) -> Div {
    nav_bar_back_to(title, actions, background, theme, |_, window, cx| {
        go_back(window, cx)
    })
}

/// As [`nav_bar`], for screens that know themselves where back is.
pub fn nav_bar_back_to(
    title: impl Into<SharedString>,
    actions: Vec<AnyElement>,
    background: Hsla,
    theme: &Theme,
    back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let title = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_size(px(17.))
        .line_height(px(22.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(actions.is_empty(), |el| el.text_center())
        .child(title.into());
    bar(background, theme)
        .child(back_chevron(back))
        .child(title)
        .when(actions.is_empty(), |el| {
            el.child(div().w(px(crate::phone_model::TOUCH_TARGET)).flex_none())
        })
        .children(actions)
}

/// The empty bar at the top of a screen, clear of the notch.
pub fn bar(background: Hsla, theme: &Theme) -> Div {
    let top = insets().top;
    h_flex()
        .relative()
        .child(patient())
        .flex_none()
        .w_full()
        .pt(top)
        .h(top + px(BAR))
        .px(px(BAR_MARGIN))
        .gap(px(2.))
        .text_color(theme.foreground)
        .bg(background)
}

/// The way back at the start of a bar. It is as high as the bar and reaches to the edge of the
/// screen, where thumbs come from.
pub fn back_chevron(back: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> IconButton {
    IconButton::new("phone-back", Icon::Back, diddy_i18n::t!("Back"))
        .size(IconButtonSize::Back)
        .on_click(back)
}

/// A bar over the rest of a screen.
pub fn screen(bar: Div, content: impl IntoElement) -> Div {
    v_flex().size_full().child(bar).child(
        v_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(content.into_any_element()),
    )
}

/// Does what a button of a phone's bars does. Not as an action: those start at whatever has the
/// keyboard focus and reach nobody when that is gone from the screen, as after closing the
/// settings or a search.
pub(super) fn on_root(
    window: &mut Window,
    cx: &mut App,
    run: impl FnOnce(&mut DiddyRoot, &mut Window, &mut Context<DiddyRoot>) + 'static,
) {
    window.defer(cx, move |window, cx| {
        if let Some(root) = window.root::<DiddyRoot>().flatten() {
            root.update(cx, |root, cx| run(root, window, cx));
        }
    });
}

pub fn open_search(window: &mut Window, cx: &mut App) {
    on_root(window, cx, |root, window, cx| {
        root.toggle_quick_search(window, cx)
    });
}

pub fn go_back(window: &mut Window, cx: &mut App) {
    on_root(window, cx, |root, window, cx| root.go_back(window, cx));
}

/// The button at the start of a header that goes back to what was there before. `None` where
/// the lists are on screen anyway.
pub fn back_button(cx: &App) -> Option<IconButton> {
    crate::state::on_phone(cx).then(|| back_chevron(|_, window, cx| go_back(window, cx)))
}

/// The back button of a screen that is still sliding in.
pub fn early_back() -> impl IntoElement {
    div()
        .id("phone-back-early")
        .absolute()
        .top_0()
        .left_0()
        .w(px(BAR))
        .h(insets().top + px(BAR))
        .child(patient())
        .on_click(|_, window, cx| go_back(window, cx))
}

/// Turns a long press that nothing under the finger wants for itself into a click with the right
/// mouse button, which opens the menus. Has to be the last child of the window: listeners are
/// asked from the last one drawn to the first, and a tooltip would take the press for itself.
pub fn long_press_menus() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |_, _, window, _| {
            window.on_mouse_event(|event: &LongPressEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble
                    || event.phase != TouchPhase::Started
                    || !crate::state::on_phone(cx)
                    || window.default_prevented()
                {
                    return;
                }
                // Taken, so that lifting the finger is not a tap on what opened.
                window.prevent_default();
                cx.stop_propagation();
                let position = event.start_position;
                // The window is busy with this event until it returns.
                window.defer(cx, move |window, cx| {
                    let button = MouseButton::Right;
                    let modifiers = Modifiers::default();
                    let down = MouseDownEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                        first_mouse: false,
                    };
                    let up = MouseUpEvent {
                        button,
                        position,
                        modifiers,
                        click_count: 1,
                    };
                    window.dispatch_event(PlatformInput::MouseDown(down), cx);
                    window.dispatch_event(PlatformInput::MouseUp(up), cx);
                });
            });
        },
    )
    .absolute()
    .size_0()
}
