use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, ElementId, Entity, Focusable as _, FontWeight, Hsla,
    MouseButton, ParentElement, Pixels, SharedString, Stateful, Styled, Window, canvas, div, fill,
    point, px, size,
};

use super::connections::OpenConnectionsMenu;
use super::{phone, titlebar};
use crate::components::{Button, FieldFrame, Spinner, TextInput, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
pub use crate::register_form_model::Field;
use crate::theme::{self, ActiveTheme as _, fs};

/// What Diddy says about itself under the sign-in card, in the introduction
/// and in About.
pub const TAGLINE: &str = diddy_i18n::t_mark!("Make Matrix yours.");

/// Width of the sign-in card.
pub const CARD_WIDTH: Pixels = px(400.);

pub const DOT_SPACING: f32 = 40.;
/// Radius of one dot.
const DOT_RADIUS: f32 = 2.;

/// Space kept above and below the card, so it never touches the window edge.
const PAGE_MARGIN: f32 = 16.;

/// `content` centred in the window while it fits, and from the top, scrolled,
/// when the window is shorter. Centring alone (`justify_center` in the scroll
/// container itself) overflows equally at both ends, and the part above the
/// top can never be scrolled to: the card's header was cut off.
fn centred_scroll(content: impl IntoElement) -> Stateful<Div> {
    // Auto margins centre the content in the free space, and are zero when
    // there is none: unlike `justify_center`, nothing is pushed above the top.
    // `flex_none` keeps the content from being squeezed to the window's height.
    v_flex()
        .id("auth-scroll")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .flex_none()
                .my_auto()
                .items_center()
                .gap(px(16.))
                .pt(px(titlebar::top_below_row(PAGE_MARGIN)))
                .pb(px(PAGE_MARGIN))
                .child(content),
        )
}

/// How high the logo of a phone's page is with the space under it, and how much stays free under
/// the footer, while `covered` is what the keyboard or the home indicator takes at the bottom.
/// Both follow the keyboard on its way up: the logo makes room and the footer goes under it.
fn beside_keyboard(covered: f32, keyboard: bool) -> (f32, f32) {
    const LOGO: f32 = 72.;
    const FOOTER: f32 = 84.;
    const KEYBOARD: f32 = 290.;
    if !keyboard {
        return (LOGO, covered + 8.);
    }
    let up = (covered / KEYBOARD).clamp(0., 1.);
    (LOGO * (1. - up), (covered - FOOTER).max(42.))
}

/// The page of a phone: the logo and the title straight on the screen, what one fills in under
/// them, and the small print at the bottom. No card: the screen is one.
fn phone_page(cx: &App, title: SharedString, content: Div) -> Div {
    let theme = cx.theme();
    let insets = phone::insets();
    let (logo_height, below) = beside_keyboard(insets.bottom.into(), insets.keyboard);
    v_flex()
        .relative()
        .size_full()
        .bg(theme.window)
        .text_color(theme.foreground)
        .child(
            v_flex()
                .id("auth-scroll")
                .size_full()
                .overflow_y_scroll()
                .child(
                    v_flex()
                        .flex_none()
                        .w_full()
                        .min_h_full()
                        .pt(insets.top + px(24.))
                        .pb(px(below))
                        .px(px(24.))
                        .gap(px(24.))
                        .child(
                            v_flex()
                                .my_auto()
                                .gap(px(28.))
                                .child(
                                    v_flex()
                                        .items_center()
                                        .child(
                                            v_flex()
                                                .h(px(logo_height))
                                                .overflow_hidden()
                                                .child(logo()),
                                        )
                                        .child(
                                            div()
                                                .text_size(fs(28.))
                                                .line_height(fs(34.))
                                                .text_center()
                                                .font_weight(FontWeight::BOLD)
                                                .child(title),
                                        ),
                                )
                                .child(content),
                        )
                        .child(footer(cx)),
                ),
        )
}

/// The logo, the page's title and `content` on a card.
fn card(cx: &App, title: impl Into<SharedString>, content: Div) -> Div {
    let theme = cx.theme();
    v_flex()
        .w(CARD_WIDTH)
        .max_w_full()
        .gap(px(20.))
        .p(px(28.))
        .rounded(theme::radius::CARD_AUTH)
        .bg(theme.background)
        .text_color(theme.foreground)
        .border_1()
        .border_color(theme.card_line)
        .shadow(theme.shadow_2())
        .child(
            v_flex().items_center().gap(px(12.)).child(logo()).child(
                div()
                    .text_size(fs(22.))
                    .line_height(fs(28.))
                    .text_center()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title.into()),
            ),
        )
        .child(content)
}

pub fn logo() -> impl IntoElement {
    theme::img(crate::assets::APP_ICON)
        .flex_none()
        .size(px(56.))
}

/// The whole page: the centred card with the footer under it, on the dots.
pub fn page(cx: &App, title: impl Into<SharedString>, content: Div) -> Stateful<Div> {
    centred_on_dots(cx, title, content).id("auth-page")
}

/// A card for waiting and connection trouble, in the same frame as the sign-in.
pub fn centred_on_dots(cx: &App, title: impl Into<SharedString>, content: Div) -> Div {
    let theme = cx.theme();
    if theme.cell.is_some() {
        return phone_page(cx, title.into(), content);
    }
    v_flex()
        .relative()
        .size_full()
        .bg(theme.window)
        .text_color(theme.foreground)
        .child(dots(theme.window_dot))
        .child(centred_scroll(
            v_flex()
                .w_full()
                .px(px(16.))
                .items_center()
                .gap(px(12.))
                .child(card(cx, title, content))
                .child(footer(cx)),
        ))
}

pub fn splash(cx: &App) -> Div {
    let theme = cx.theme();
    centred_on_dots(
        cx,
        diddy_i18n::t!("Diddy"),
        h_flex()
            .justify_center()
            .gap(px(8.))
            .py(px(8.))
            .child(Spinner::new().size(px(20.)))
            .child(
                div()
                    .text_size(fs(14.))
                    .text_color(theme.muted_foreground)
                    .child(diddy_i18n::t!("Preparing your login …")),
            ),
    )
}

fn connections_button() -> Button {
    Button::new("connections", diddy_i18n::t!("Connections"))
        .ghost()
        .before(icon(Icon::Link, px(16.)))
        .on_click(|_, window, cx| {
            window.dispatch_action(Box::new(OpenConnectionsMenu), cx);
        })
}

pub fn dot_centers(width: f32, height: f32) -> Vec<(f32, f32)> {
    let half = DOT_SPACING / 2.;
    let along = |extent: f32| {
        (0..)
            .map(move |ix| half + ix as f32 * DOT_SPACING)
            .take_while(move |centre| centre - DOT_RADIUS < extent)
    };
    along(height)
        .flat_map(|y| along(width).map(move |x| (x, y)))
        .collect()
}

/// The dot pattern as a layer behind its parent's children.
fn dots(color: Hsla) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            for (x, y) in dot_centers(width, height) {
                let origin = bounds.origin + point(px(x - DOT_RADIUS), px(y - DOT_RADIUS));
                let side = px(2. * DOT_RADIUS);
                window.paint_quad(
                    fill(Bounds::new(origin, size(side, side)), color).corner_radii(px(DOT_RADIUS)),
                );
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

fn footer(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .items_center()
        .gap(px(4.))
        .child(connections_button())
        .child(
            h_flex()
                .flex_wrap()
                .justify_center()
                .gap_x(px(12.))
                .text_size(fs(12.))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::text(TAGLINE))
                .child(format!("v{}", env!("CARGO_PKG_VERSION")))
                .child(diddy_i18n::t!("Powered by Matrix")),
        )
}

/// A label above a control, with what is wrong with it underneath.
pub fn field(
    cx: &App,
    label: impl Into<SharedString>,
    control: impl IntoElement,
    problem: Option<SharedString>,
) -> Div {
    let label: SharedString = label.into();
    v_flex()
        .gap(px(4.))
        .child(
            div()
                .text_size(fs(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(label),
        )
        .child(control)
        .children(problem.map(|problem| problem_line(cx, problem)))
}

/// What went wrong and what to do about it.
pub fn problem_line(cx: &App, message: SharedString) -> Div {
    let theme = cx.theme();
    h_flex()
        .items_start()
        .gap(px(6.))
        .text_size(fs(13.))
        .line_height(fs(18.))
        .text_color(theme.danger)
        .child(
            h_flex()
                .flex_none()
                .h(fs(18.))
                .child(icon(Icon::Warning, px(14.)).color(theme.danger)),
        )
        .child(div().flex_1().min_w_0().child(message))
}

/// The box around a text field, with a button at its end. The input draws only
/// its text, so the box gives it the padding, and a click there focuses it.
pub fn input_row(
    cx: &App,
    input: Entity<TextInput>,
    trailing: Option<AnyElement>,
    invalid: bool,
) -> FieldFrame {
    let theme = cx.theme();
    let focused = input.clone();
    let mut row = h_flex()
        .min_h(fs(if theme.cell.is_some() { 50. } else { 44. }))
        .rounded(theme::radius::CONTROL)
        .bg(theme.input_background)
        .overflow_hidden()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px(px(12.))
                .cursor_text()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    window.focus(&focused.focus_handle(cx), cx);
                })
                .child(input.clone()),
        );
    if let Some(trailing) = trailing {
        row = row.child(h_flex().flex_none().pr(px(6.)).child(trailing));
    }
    FieldFrame::new(input, row).invalid(invalid)
}

/// The "or" line between two ways of signing in.
pub fn or_divider(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .items_center()
        .gap(px(12.))
        .child(div().flex_1().h(px(1.)).bg(theme.card_line))
        .child(
            div()
                .text_size(fs(12.))
                .text_color(theme.muted_foreground)
                .child(diddy_i18n::t!("or")),
        )
        .child(div().flex_1().h(px(1.)).bg(theme.card_line))
}

/// A small text link ("Forgot password?", "Change").
pub fn text_link(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let theme = cx.theme();
    let link = div()
        .id(id)
        .flex_none()
        .px(px(4.))
        .rounded(px(4.))
        .text_size(fs(13.))
        .line_height(fs(20.))
        .text_color(theme.link)
        .child(label.into());
    if disabled {
        link.opacity(0.5)
    } else {
        focus::control(link, theme)
            .cursor_pointer()
            .hover(|el| el.underline())
            .on_click(move |event, window, cx| on_click(event, window, cx))
    }
}

/// A question with the link that answers it, centred: "New here? Create an account".
pub fn question(cx: &App, question: &'static str, link: Stateful<Div>) -> Div {
    h_flex()
        .flex_wrap()
        .justify_center()
        .gap(px(4.))
        .text_size(fs(13.))
        .text_color(cx.theme().muted_foreground)
        .child(question)
        .child(link)
}

/// Something wrong with a form, in plain words, and where to say so.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub field: Field,
    pub message: SharedString,
}

impl Problem {
    pub fn new(field: Field, message: impl Into<SharedString>) -> Self {
        Self {
            field,
            message: message.into(),
        }
    }
}

/// The message of `problem` if it belongs to `field`.
pub fn problem_at(problem: &Option<Problem>, field: Field) -> Option<SharedString> {
    problem
        .as_ref()
        .filter(|problem| problem.field == field)
        .map(|problem| problem.message.clone())
}

/// Whether `error` is one of the core's messages about an address, whichever
/// it names; `message` is that message with `\0` for the address.
fn is_about_address(error: &str, message: &str) -> bool {
    let mut parts = message.split('\u{0}');
    let first = parts.next().unwrap_or_default();
    let Some(mut rest) = error.strip_prefix(first) else {
        return false;
    };
    parts.all(|part| match rest.find(part) {
        Some(at) => {
            rest = &rest[at + part.len()..];
            true
        }
        None => false,
    })
}

/// The core's "Could not connect to …" message.
fn is_could_not_connect(error: &str) -> bool {
    let named = diddy_i18n::t!("Could not connect to {{address}}.", address = "\u{0}");
    error == diddy_i18n::t!("Could not connect to the homeserver.")
        || is_about_address(error, &named)
}

/// The core's message about a server without encryption.
fn is_not_encrypted(error: &str) -> bool {
    let named = diddy_i18n::t!(
        "{{address}} does not encrypt connections. Enter http://{{address}} to use it anyway.",
        address = "\u{0}"
    );
    is_about_address(error, &named)
}

/// What a failed request to `server` means: a server that cannot be reached or
/// found, too many tries, or else the error as it is.
pub fn request_problem(error: &str, server: &str) -> Problem {
    if is_could_not_connect(error) {
        return Problem::new(
            Field::Server,
            diddy_i18n::t!(
                "{{error}} Check your internet connection and the server address.",
                error = error
            ),
        );
    }
    if is_not_encrypted(error) {
        return Problem::new(Field::Server, error.to_owned());
    }
    if error.starts_with("homeserver not found") {
        return Problem::new(
            Field::Server,
            diddy_i18n::t!(
                "No Matrix server found at {{server}}. Check the spelling, for example matrix.org.",
                server = server
            ),
        );
    }
    if error.contains("M_LIMIT_EXCEEDED") {
        return Problem::new(
            Field::Form,
            diddy_i18n::t!("Too many attempts. Wait a moment, then try again."),
        );
    }
    Problem::new(Field::Form, error.to_owned())
}

/// [`request_problem`] for a password sign-in, where a refusal means the
/// password or the account.
pub fn login_problem(error: &str, server: &str) -> Problem {
    if error.contains("M_USER_DEACTIVATED") {
        Problem::new(
            Field::Username,
            diddy_i18n::t!("This account is deactivated. Ask the server’s administrator."),
        )
    } else if error.contains("M_USER_LOCKED") || error.contains("M_USER_SUSPENDED") {
        Problem::new(
            Field::Username,
            diddy_i18n::t!(
                "Your homeserver has restricted this account. Contact its administrator for help."
            ),
        )
    } else if error.contains("M_FORBIDDEN") {
        Problem::new(
            Field::Password,
            diddy_i18n::t!("Wrong username or password. Try again or reset your password."),
        )
    } else {
        request_problem(error, server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dots_sit_in_the_middle_of_every_square() {
        assert_eq!(dot_centers(80., 40.), vec![(20., 20.), (60., 20.)]);
    }

    #[test]
    fn the_keyboard_takes_the_logo_and_the_footer_away() {
        assert_eq!(beside_keyboard(34., false), (72., 42.));
        assert_eq!(beside_keyboard(34., true).1, 42.);
        let (logo, below) = beside_keyboard(336., true);
        assert_eq!((logo, below), (0., 252.));
        let half = beside_keyboard(145., true);
        assert_eq!(half, (36., 61.));
    }

    #[test]
    fn dots_cut_by_the_edge_are_kept() {
        // The dot at 100 reaches back to 98, inside a 99 px wide area.
        let row: Vec<f32> = dot_centers(99., 40.).into_iter().map(|(x, _)| x).collect();
        assert_eq!(row, vec![20., 60., 100.]);
        // At 98 px it would be outside.
        assert_eq!(dot_centers(98., 40.).len(), 2);
    }

    #[test]
    fn dots_cover_a_window() {
        assert_eq!(dot_centers(1280., 800.).len(), 32 * 20);
        assert!(dot_centers(0., 0.).is_empty());
    }

    #[test]
    fn a_refused_password_is_said_at_the_password_field() {
        let error =
            "the server returned an error: [403 / M_FORBIDDEN] Invalid username or password";
        let problem = login_problem(error, "example.org");
        assert_eq!(problem.field, Field::Password);
        assert!(problem.message.starts_with("Wrong username or password."));
        // Anywhere else a refusal is the server's own words.
        assert_eq!(request_problem(error, "example.org").field, Field::Form);
        assert_eq!(
            login_problem("[403 / M_USER_DEACTIVATED] gone", "example.org").field,
            Field::Username
        );
    }

    #[test]
    fn a_restricted_account_needs_help_from_the_homeserver() {
        for code in ["M_USER_LOCKED", "M_USER_SUSPENDED"] {
            let problem = login_problem(code, "example.org");
            assert_eq!(problem.field, Field::Username);
            assert!(problem.message.contains("administrator"));
        }
    }

    #[test]
    fn server_trouble_is_said_at_the_server() {
        for error in [
            "Could not connect to localhost:1.",
            "Could not connect to the homeserver.",
        ] {
            let problem = login_problem(error, "localhost:1");
            assert_eq!(problem.field, Field::Server, "{error}");
            assert!(problem.message.starts_with(error));
        }
        let plain = "10.0.0.2:8008 does not encrypt connections. \
                     Enter http://10.0.0.2:8008 to use it anyway.";
        let problem = login_problem(plain, "10.0.0.2:8008");
        assert_eq!(problem, Problem::new(Field::Server, plain));
        let missing = login_problem("homeserver not found: nope", "exmaple.org");
        assert_eq!(missing.field, Field::Server);
        assert!(missing.message.contains("exmaple.org"));
    }

    #[test]
    fn too_many_tries_are_plain_words() {
        let limited = request_problem("[429 / M_LIMIT_EXCEEDED] slow down", "a");
        assert!(limited.message.starts_with("Too many attempts."));
        assert_eq!(request_problem("boom", "a").message.as_ref(), "boom");
    }

    #[test]
    fn a_problem_shows_only_at_its_field() {
        let problem = Some(Problem::new(Field::Email, "no"));
        assert_eq!(problem_at(&problem, Field::Email).as_deref(), Some("no"));
        assert_eq!(problem_at(&problem, Field::Password), None);
        assert_eq!(problem_at(&None, Field::Email), None);
    }
}
