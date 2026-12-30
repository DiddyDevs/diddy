//! The settings of a phone are made of these: rows on inset cards, as the system's own settings
//! have them, with grey text over and under a card.

use std::cell::Cell as FieldCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, DispatchPhase, ElementId, Entity, EntityId, Focusable as _,
    FontWeight, Hsla, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    SharedString, TouchDragEvent, TouchPhase, Window, canvas, div, px, relative,
};

use super::kit::{self, fs};
use crate::audio_model::seek_fraction;
use crate::components::press::press_mark;
use crate::components::{Spinner, TextInput, h_flex, icon, v_flex};
use crate::custom_theme_model::{slider_fraction, slider_value};
use crate::icons::Icon;
use crate::native::{Haptic, haptic};
use crate::phone_model::TOUCH_TARGET;
use crate::phone_theme::faint;
use crate::theme::{ActiveTheme as _, Theme};
use crate::views::phone;

/// The corners of a card.
pub const RADIUS: f32 = 15.;
/// From the edge of the screen to a card, and from a card's edge to its text.
pub const MARGIN: f32 = 16.;
/// The side of a sign, and where the text after it starts.
pub(super) const SIGN: f32 = 25.;
const AFTER_SIGN: f32 = MARGIN + SIGN + 13.;

/// A text size of iOS in points, which the "Text Size" setting scales. A message is 16 points on
/// a phone and 15 elsewhere (`phone_model::text_scale`), which is taken back here.
pub const fn pt(points: f32) -> gpui::Rems {
    fs(points * 15. / 16.)
}

/// The size of the name under a small picture, in pixels. It grows with the "Text Size" setting
/// only as far as the name has room: the system stops such names early too.
pub fn caption_size(font_scale: u16) -> f32 {
    12. * (f32::from(font_scale) / 100.).clamp(0.9, 1.15)
}

/// A field for a row of a phone: without a frame, and in the size of the rows. It stays as it is
/// on a computer.
pub fn sized(input: TextInput, cx: &App) -> TextInput {
    if crate::state::on_phone(cx) {
        input.bare(true).text_size(kit::field_size(cx))
    } else {
        input
    }
}

/// What is at the end of a row.
#[derive(Default)]
pub enum End {
    #[default]
    Nothing,
    /// It leads to another page.
    Chevron,
    /// It is the chosen one.
    Check(bool),
    Busy,
    Own(AnyElement),
}

pub type Press = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// A row of a card.
pub struct Cell {
    id: ElementId,
    title: SharedString,
    color: Option<Hsla>,
    detail: Option<SharedString>,
    value: Option<SharedString>,
    sign: Option<(Icon, u32)>,
    /// A picture before the title and how wide it is.
    picture: Option<(AnyElement, f32)>,
    /// How much waits behind it, in the accent colour.
    badge: usize,
    end: End,
    /// All of the row instead of a title and what belongs to it.
    content: Option<AnyElement>,
    press: Option<Press>,
}

impl Cell {
    pub fn new(id: impl Into<ElementId>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            color: None,
            detail: None,
            value: None,
            sign: None,
            picture: None,
            badge: 0,
            end: End::default(),
            content: None,
            press: None,
        }
    }

    /// Something that is not a titled row, at the row's margins.
    pub fn own(id: impl Into<ElementId>, content: impl IntoElement) -> Self {
        Self {
            content: Some(content.into_any_element()),
            ..Self::new(id, "")
        }
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    /// A small second line: a fact such as an address, not an explanation.
    pub fn detail(mut self, detail: Option<SharedString>) -> Self {
        self.detail = detail.filter(|detail| !detail.is_empty());
        self
    }

    /// What is set, in grey at the end.
    pub fn value(mut self, value: Option<SharedString>) -> Self {
        self.value = value.filter(|value| !value.is_empty());
        self
    }

    pub fn sign(mut self, sign: Option<(Icon, u32)>) -> Self {
        self.sign = sign;
        self
    }

    pub fn picture(mut self, picture: impl IntoElement, width: f32) -> Self {
        self.picture = Some((picture.into_any_element(), width));
        self
    }

    /// Nothing is drawn for 0.
    pub fn badge(mut self, count: usize) -> Self {
        self.badge = count;
        self
    }

    pub fn end(mut self, end: End) -> Self {
        self.end = end;
        self
    }

    pub fn on_press(
        mut self,
        press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.press = Some(Rc::new(press));
        self
    }

    /// Where its text starts, and with it the line over the next row.
    fn text_at(&self) -> f32 {
        match &self.picture {
            Some((_, width)) => MARGIN + width + 13.,
            None if self.sign.is_some() => AFTER_SIGN,
            None => MARGIN,
        }
    }

    fn draw(self, room: f32, scale: f32, theme: &Theme) -> AnyElement {
        let press = self.press.clone();
        let row = h_flex()
            .id(self.id)
            .relative()
            .w_full()
            .min_h(px(if self.sign.is_some() || self.picture.is_some() {
                46.
            } else {
                TOUCH_TARGET
            }))
            .px(px(MARGIN))
            .text_size(pt(15.5))
            .line_height(pt(20.))
            .when(press.is_some(), |el| el.child(press_mark(theme)))
            .when_some(press, |el, press| {
                el.on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    press(event, window, cx)
                })
            });
        if let Some(content) = self.content {
            return row.py(px(11.)).child(content).into_any_element();
        }
        let below = self.value.as_ref().is_some_and(|value| {
            let taken = self.sign.map_or(0., |_| SIGN + 13.) + 24.;
            value_goes_below(&self.title, value, (room - taken) / scale)
        });
        let value = self.value.map(|value| {
            div()
                .min_w_0()
                .text_color(theme.muted_foreground)
                .map(|el| {
                    if below {
                        el.text_size(pt(15.)).line_height(pt(20.))
                    } else {
                        el.truncate().flex_shrink_0()
                    }
                })
                .child(value)
        });
        let (value_below, value) = if below { (value, None) } else { (None, value) };
        let end = match self.end {
            End::Nothing => None,
            End::Chevron => Some(chevron(theme)),
            End::Check(on) => Some(
                // Its place is kept, so that nothing wraps anew with the choice.
                h_flex()
                    .w(px(22.))
                    .justify_end()
                    .children(on.then(|| icon(Icon::Check, px(21.)).color(theme.primary)))
                    .into_any_element(),
            ),
            End::Busy => Some(Spinner::new().size(px(18.)).into_any_element()),
            End::Own(end) => Some(end),
        };
        let gap = if self.picture.is_some() || self.sign.is_some() {
            13.
        } else {
            0.
        };
        row.gap(px(8.))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(px(gap))
                    .children(self.picture.map(|(picture, width)| {
                        h_flex()
                            .flex_none()
                            .w(px(width))
                            .justify_center()
                            .child(picture)
                    }))
                    .children(self.sign.map(|(glyph, color)| kit::sign(glyph, color)))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .py(px(if self.detail.is_some() || value_below.is_some() {
                                8.
                            } else {
                                9.
                            }))
                            .gap(px(1.))
                            .child(
                                div()
                                    .min_w_0()
                                    .when_some(self.color, |el, color| el.text_color(color))
                                    .child(self.title),
                            )
                            .children(value_below)
                            .children(self.detail.map(|detail| {
                                div()
                                    .min_w_0()
                                    .text_size(pt(13.))
                                    .line_height(pt(18.))
                                    .text_color(theme.muted_foreground)
                                    .child(detail)
                            })),
                    ),
            )
            .children(value)
            .children((self.badge > 0).then(|| {
                let around = theme.cell.unwrap_or(theme.card);
                div()
                    .flex_none()
                    .child(crate::views::phone::count_badge(self.badge, around, theme))
            }))
            .children(end.map(|end| div().flex_none().child(end)))
            .into_any_element()
    }
}

pub fn chevron(theme: &Theme) -> AnyElement {
    h_flex()
        // The glyph has room around it, which would set it off from the edge.
        .mr(px(-4.))
        .child(icon(Icon::ChevronRight, px(18.)).color(theme.foreground.opacity(0.3)))
        .into_any_element()
}

/// Whether a value stands under the title instead of at the end of the row, for want of room:
/// both are shown whole. `room` is in points at the normal text size.
pub fn value_goes_below(title: &str, value: &str, room: f32) -> bool {
    // The mean width of a letter at 17 points, on the wide side.
    const LETTER: f32 = 8.4;
    let letters = title.chars().count() + value.chars().count();
    letters as f32 * LETTER + 12. > room
}

/// A card with its grey texts.
#[derive(Default)]
pub struct Cells {
    title: Option<SharedString>,
    cells: Vec<Cell>,
    notes: Vec<SharedString>,
    error: Option<SharedString>,
}

impl Cells {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn titled(title: impl Into<SharedString>) -> Self {
        Self {
            title: Some(title.into()),
            ..Self::default()
        }
    }

    pub fn title(mut self, title: Option<&'static str>) -> Self {
        self.title = title.map(|title| diddy_i18n::text(title).into());
        self
    }

    pub fn cell(mut self, cell: Cell) -> Self {
        self.cells.push(cell);
        self
    }

    pub fn cells(mut self, cells: impl IntoIterator<Item = Cell>) -> Self {
        self.cells.extend(cells);
        self
    }

    /// Says something under the card.
    pub fn note(mut self, note: impl Into<SharedString>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn error(mut self, error: Option<SharedString>) -> Self {
        self.error = error.or(self.error);
        self
    }

    /// `None` with nothing to show.
    pub fn draw(self, window: &Window, cx: &App) -> Option<AnyElement> {
        if self.cells.is_empty() && self.notes.is_empty() && self.error.is_none() {
            return None;
        }
        let theme = cx.theme();
        let width = f32::from(phone::width(window));
        let room = width - 4. * MARGIN;
        let scale = f32::from(crate::settings::get(cx).font_scale) / 100.;
        let gray = |text: SharedString| {
            div()
                .px(px(MARGIN))
                .text_size(pt(13.))
                .line_height(pt(18.))
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let has_cells = !self.cells.is_empty();
        let mut card = v_flex()
            .w_full()
            .rounded(px(RADIUS))
            .overflow_hidden()
            .bg(kit::card_fill(theme));
        let mut line_at = None;
        for cell in self.cells {
            let at = cell.text_at();
            let row = div()
                .relative()
                .w_full()
                .children(line_at.map(|at| {
                    div()
                        .absolute()
                        .top_0()
                        .left(px(at))
                        .right(px(MARGIN))
                        .h(px(1.))
                        .bg(theme.border)
                }))
                .child(cell.draw(room, scale, theme));
            line_at = Some(at);
            card = card.child(row);
        }
        Some(
            v_flex()
                .w_full()
                .gap(px(7.))
                .children(self.title.map(gray))
                .when(has_cells, |el| el.child(card))
                .children(self.error.map(|error| gray(error).text_color(theme.danger)))
                .children(self.notes.into_iter().map(gray))
                .into_any_element(),
        )
    }
}

thread_local! {
    /// The field with the cursor that was drawn last, and where it ends.
    static TYPED_INTO: FieldCell<Option<(EntityId, f32)>> = const { FieldCell::new(None) };
}

/// Which field has the cursor, and where it ends in the window.
pub fn typed_into() -> Option<(EntityId, f32)> {
    TYPED_INTO.get()
}

pub fn forget_field() {
    TYPED_INTO.set(None);
}

/// Laid over the row of a field, tells where it is while it has the cursor.
pub fn field_place(input: &Entity<TextInput>) -> impl IntoElement + use<> {
    let input = input.clone();
    canvas(
        move |bounds, window, cx| {
            if input.focus_handle(cx).is_focused(window) {
                TYPED_INTO.set(Some((input.entity_id(), bounds.bottom().into())));
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Where a page scrolls to (an offset of zero or less) so that a field that ends at `field` is
/// not under the keyboard, with a little room below it. `end` is where the page ends.
pub fn above_keyboard(offset: f32, field: f32, end: f32, most: f32) -> f32 {
    const ROOM: f32 = 24.;
    let hidden = (field + ROOM - end).max(0.);
    (offset - hidden).clamp(-most.max(0.), 0.)
}

/// Reserve about one short word and its cursor before the action takes a second line.
/// Flex wrapping accounts for the actual width of the translated action.
fn field_layout(with_action: bool) -> (gpui::Div, gpui::Div) {
    let row = h_flex().relative().w_full().min_h(pt(22.)).gap(px(12.));
    let input = h_flex().flex_1().min_w_0().h(pt(22.));
    if with_action {
        (row.flex_wrap(), input.flex_basis(pt(144.)))
    } else {
        (row, input)
    }
}

/// A text field that is a row: what goes in, and at the end what it is good for.
pub fn field(
    id: impl Into<ElementId>,
    label: Option<SharedString>,
    input: Entity<TextInput>,
    end: End,
    theme: &Theme,
) -> Cell {
    let (row, editor) = field_layout(label.is_none() && matches!(end, End::Own(_)));
    let end = match end {
        End::Own(end) => Some(end),
        End::Busy => Some(Spinner::new().size(px(18.)).into_any_element()),
        _ => None,
    };
    Cell::own(
        id,
        row.child(field_place(&input))
            .children(label.map(|label| {
                div()
                    .flex_none()
                    .max_w(relative(0.45))
                    .text_color(theme.foreground)
                    .child(label)
            }))
            // The field is higher than a line, so that a finger finds it.
            .child(editor.child(input))
            .children(end.map(|end| div().flex_none().ml_auto().my(px(-11.)).child(end))),
    )
}

/// A word that does something, at the end of a row with a field.
pub fn word(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    theme: &Theme,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    h_flex()
        .id(id)
        .relative()
        .h(px(TOUCH_TARGET))
        .px(px(4.))
        .mr(px(-4.))
        .text_size(pt(17.))
        .text_color(if enabled { theme.primary } else { faint(theme) })
        .child(label.into())
        .when(enabled, |el| {
            el.child(press_mark(theme))
                .on_click(move |event, window, cx| {
                    cx.stop_propagation();
                    press(event, window, cx)
                })
        })
        .into_any_element()
}

type SlideTo = Rc<dyn Fn(Pixels, &mut Window, &mut App)>;

/// The slider of iOS in all the width it gets, with a glyph for less at its start and one for
/// more at its end. The slide tells `on_change` whenever the value changes.
#[allow(clippy::too_many_arguments)]
pub fn slider(
    cx: &mut App,
    window: &mut Window,
    id: impl Into<ElementId>,
    value: f32,
    (min, max, step): (f32, f32, f32),
    less: Option<AnyElement>,
    more: Option<AnyElement>,
    track: Option<Vec<gpui::Background>>,
    on_change: impl Fn(f32, &mut Window, &mut App) + 'static,
) -> AnyElement {
    const KNOB: f32 = 27.;
    let id = id.into();
    let held = window.use_keyed_state(id.clone(), cx, |_, _| false);
    let theme = cx.theme();
    let fraction = slider_fraction(value, min, max);
    let line = match track {
        Some(parts) => h_flex()
            .size_full()
            .rounded_full()
            .overflow_hidden()
            .children(
                parts
                    .into_iter()
                    .map(|part| div().h_full().flex_1().bg(part)),
            ),
        None => h_flex()
            .size_full()
            .rounded_full()
            .bg(theme.foreground.opacity(0.14))
            .child(
                div()
                    .h_full()
                    .w(relative(fraction))
                    .rounded_full()
                    .bg(theme.primary),
            ),
    };
    let ends = |end: Option<AnyElement>| {
        end.map(|end| {
            div()
                .flex_none()
                .text_color(theme.muted_foreground)
                .child(end)
        })
    };
    let on_change = Rc::new(on_change);
    let fingers = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let to: SlideTo = Rc::new(move |x, window, cx| {
                // The knob stays on the track with its whole width.
                let half = KNOB / 2.;
                let left = f32::from(bounds.left()) + half;
                let width = f32::from(bounds.size.width) - KNOB;
                let next = slider_value(seek_fraction(x.into(), left, width), min, max, step);
                if (next - value).abs() > step / 100. {
                    haptic(Haptic::Selection, cx);
                    on_change(next, window, cx);
                }
            });
            let (go, hold) = (to.clone(), held.clone());
            window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble {
                    return;
                }
                match event.phase {
                    TouchPhase::Started if bounds.contains(&event.position) => {
                        // Taken: neither the page nor the way back follows this finger.
                        window.prevent_default();
                        cx.stop_propagation();
                        hold.update(cx, |held, _| *held = true);
                    }
                    TouchPhase::Started => return,
                    _ if !*hold.read(cx) => return,
                    TouchPhase::Moved => {}
                    _ => hold.update(cx, |held, _| *held = false),
                }
                if event.phase != TouchPhase::Cancelled {
                    go(event.position.x, window, cx);
                }
            });
            let (go, hold) = (to.clone(), held.clone());
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && bounds.contains(&event.position)
                {
                    hold.update(cx, |held, _| *held = true);
                    go(event.position.x, window, cx);
                }
            });
            let (go, hold) = (to, held.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.pressed_button == Some(MouseButton::Left)
                    && *hold.read(cx)
                {
                    go(event.position.x, window, cx);
                }
            });
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && *held.read(cx) {
                    held.update(cx, |held, _| *held = false);
                }
            });
        },
    )
    .absolute()
    .size_full();
    h_flex()
        .w_full()
        .gap(px(12.))
        .children(ends(less))
        .child(
            div()
                .id(id)
                .relative()
                .flex_1()
                .min_w_0()
                .h(px(TOUCH_TARGET))
                .my(px(-11.))
                .child(
                    div()
                        .absolute()
                        .top(px((TOUCH_TARGET - 5.) / 2.))
                        .left_0()
                        .right_0()
                        .h(px(5.))
                        .child(line),
                )
                .child(
                    // As wide as the way of the knob.
                    div()
                        .absolute()
                        .top(px((TOUCH_TARGET - KNOB) / 2.))
                        .left_0()
                        .right(px(KNOB))
                        .child(
                            div()
                                .absolute()
                                .left(relative(fraction))
                                .size(px(KNOB))
                                .rounded_full()
                                .bg(gpui::white())
                                .shadow(vec![gpui::BoxShadow {
                                    color: gpui::black().opacity(0.25),
                                    offset: gpui::point(px(0.), px(2.)),
                                    blur_radius: px(6.),
                                    spread_radius: px(0.),
                                    inset: false,
                                }]),
                        ),
                )
                .child(fingers),
        )
        .children(ends(more))
        .into_any_element()
}

/// How high the bar is under the notch.
const BAR: f32 = 48.;

/// The bar over a page: the way back, and the title in the middle once `shown`.
pub fn bar(
    back: impl IntoElement,
    title: Option<SharedString>,
    action: Option<AnyElement>,
    theme: &Theme,
) -> gpui::Div {
    const SIDE: f32 = 52.;
    let top = phone::insets().top;
    h_flex()
        .relative()
        .child(phone::patient())
        .flex_none()
        .w_full()
        .pt(top)
        .h(top + px(BAR))
        .px(px(12.))
        .bg(theme.window)
        .child(h_flex().flex_none().w(px(SIDE)).child(back))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_center()
                .text_size(px(16.))
                .line_height(px(21.))
                .font_weight(FontWeight::MEDIUM)
                .children(title),
        )
        .child(
            h_flex()
                .flex_none()
                .justify_end()
                .w(px(SIDE))
                .children(action),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_field_with_an_action_can_wrap_before_the_editor_gets_squeezed() {
        let (mut row, mut editor) = field_layout(true);
        assert_eq!(row.style().flex_wrap, Some(gpui::FlexWrap::Wrap));
        let Some(gpui::Length::Definite(basis)) = editor.style().flex_basis else {
            panic!("the editor needs a preferred width");
        };
        // At 320 points, the German Add action leaves these measured widths on one line.
        let preferred = |scale| {
            let rem = crate::theme::rem_size(crate::phone_model::text_scale(scale, true));
            basis.to_pixels(px(256.).into(), rem)
        };
        assert!(preferred(100) <= px(146.));
        assert!(preferred(150) > px(100.));
        let (mut labeled, _) = field_layout(false);
        assert_ne!(labeled.style().flex_wrap, Some(gpui::FlexWrap::Wrap));
    }

    #[test]
    fn a_text_of_17_points_is_17_pixels_at_the_normal_size() {
        let scale = crate::phone_model::text_scale(100, true);
        let rem = f32::from(crate::theme::rem_size(scale));
        assert!((pt(17.).0 * rem - 17.).abs() < 0.1);
    }

    #[test]
    fn names_under_pictures_stop_growing() {
        assert_eq!(caption_size(100), 12.);
        assert_eq!(caption_size(150), caption_size(120));
        assert!(caption_size(75) >= 10.);
    }

    #[test]
    fn a_field_moves_up_only_as_far_as_the_keyboard_hides_it() {
        // The page ends at 516, above the keyboard.
        assert_eq!(above_keyboard(0., 300., 516., 400.), 0.);
        assert_eq!(above_keyboard(0., 560., 516., 400.), -68.);
        assert_eq!(above_keyboard(-100., 560., 516., 400.), -168.);
        // No further than the page goes.
        assert_eq!(above_keyboard(0., 900., 516., 200.), -200.);
        assert_eq!(above_keyboard(0., 900., 516., 0.), 0.);
    }

    #[test]
    fn long_values_go_under_the_title() {
        // An iPhone with 393 points: 329 on a card.
        assert!(!value_goes_below("Message Layout", "Modern", 305.));
        assert!(!value_goes_below("Theme", "Catppuccin Mocha", 305.));
        assert!(value_goes_below(
            "Benachrichtigungsinhalt",
            "Vollständige Vorschau",
            305.
        ));
        // Larger text leaves room for fewer letters.
        assert!(value_goes_below("Nachrichtenlayout", "Kompakt", 305. / 1.5));
    }
}
