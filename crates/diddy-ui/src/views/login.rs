use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use diddy_core::{
    ConnectionProfile, LoginOptions, LoginRequest, OAuthLoginRequest, SsoLoginRequest,
    normalize_reset_email,
};
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClickEvent, Div, Entity, EventEmitter, Focusable as _, FontWeight, MouseButton,
    Pixels, Point, RenderImage, SharedString, Subscription, Task, Window, canvas, div, point, px,
};

use super::auth::{self, Field, Problem, problem_at};
use super::intro::IntroOpen;
use super::oauth;
use super::oauth::{BrowserButton, BrowserLogin};

use crate::components::focus;
use crate::components::{Button, ContextMenu, IconButton, InputEvent, TextInput, h_flex, v_flex};
use crate::icons::Icon;
use crate::native::FieldKind;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, fs};

#[cfg(test)]
mod spec;

const SERVERS: [&str; 4] = ["matrix.org", "mozilla.org", "tchncs.de", "4d2.org"];

const MENU_GAP: Pixels = px(4.);

fn menu_placement(field: Bounds<Pixels>) -> (Point<Pixels>, Pixels) {
    (
        field.bottom_left() + point(px(0.), MENU_GAP),
        field.size.width,
    )
}

fn matching_servers<'a>(servers: &[&'a str], typed: &str) -> Vec<&'a str> {
    let typed = typed.trim().to_lowercase();
    let typed = typed
        .strip_prefix("https://")
        .or_else(|| typed.strip_prefix("http://"))
        .unwrap_or(&typed);
    if typed.is_empty() || servers.iter().any(|server| server.to_lowercase() == typed) {
        return servers.to_vec();
    }
    servers
        .iter()
        .copied()
        .filter(|server| server.to_lowercase().contains(typed))
        .collect()
}

/// The state of a homeserver picker's list.
#[derive(Default)]
pub(super) struct ServerMenu {
    open: bool,
    /// The list was open when the chevron was pressed. A press outside closes
    /// the list before the chevron hears of it, so without this the click
    /// that is meant to close it would open it again.
    was_open: bool,
    /// Where the field was drawn last; the list hangs below it.
    field: Rc<Cell<Bounds<Pixels>>>,
    /// The field shows instead of the one-line summary: "Change" was pressed,
    /// or see [`Self::shows_field`].
    expanded: bool,
    /// Why the homeserver cannot be used, shown under its field.
    pub(super) problem: Option<SharedString>,
}

impl ServerMenu {
    /// Store the message where this step can show it and return the field to focus.
    pub(super) fn place_problem(
        &mut self,
        mut problem: Problem,
        shows_server: bool,
        form: &mut Option<Problem>,
    ) -> Field {
        if problem.field == Field::Server {
            if shows_server {
                self.problem = Some(problem.message);
                *form = None;
                return Field::Server;
            }
            problem.field = Field::Form;
        }
        let field = problem.field;
        *form = Some(problem);
        field
    }

    /// Whether the homeserver shows as a field rather than as one line: also
    /// while there is something wrong with it or there is none. From then on
    /// it stays a field: the first letter one types there takes the problem
    /// away, and must not take the field away with it.
    fn shows_field(&mut self, server: &str) -> bool {
        self.expanded |= self.problem.is_some() || server.is_empty();
        self.expanded
    }
}

pub(super) trait ServerPicker: Sized + 'static {
    fn server_menu(&mut self) -> &mut ServerMenu;
    fn server_input(&self) -> &Entity<TextInput>;

    /// The homeserver as one line, "Sign in on matrix.org · Change", which
    /// opens into its field and picker. Something wrong with the server opens
    /// it as well.
    fn server_section(&mut self, lead: &'static str, cx: &mut Context<Self>) -> Div {
        let label = oauth::server_label(self.server_input().read(cx).value());
        let menu = self.server_menu();
        let problem = menu.problem.clone();
        if !menu.shows_field(&label) {
            let link = auth::text_link(
                cx,
                "server-change",
                diddy_i18n::t!("Change"),
                false,
                cx.listener(|this, _, window, cx| {
                    this.server_menu().expanded = true;
                    let input = this.server_input().clone();
                    window.focus(&input.focus_handle(cx), cx);
                    cx.notify();
                }),
            );
            return h_flex()
                .flex_wrap()
                .justify_center()
                .gap(px(4.))
                .text_size(fs(13.))
                .child(div().text_color(cx.theme().muted_foreground).child(lead))
                .child(
                    div()
                        .max_w_full()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(link);
        }
        let ServerMenu { open, field, .. } = self.server_menu();
        let (open, field) = (*open, field.clone());
        let recorded = field.clone();
        let chevron = div()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, _| this.server_menu().was_open = open),
            )
            .child(
                IconButton::new(
                    "homeserver-picker",
                    Icon::ChevronBottom,
                    diddy_i18n::t!("Choose a server"),
                )
                .on_click({
                    let this = cx.weak_entity();
                    move |_: &ClickEvent, _, cx| {
                        this.update(cx, |this, cx| {
                            let menu = this.server_menu();
                            let was_open = std::mem::take(&mut menu.was_open);
                            menu.open = !was_open;
                            cx.notify();
                        })
                        .ok();
                    }
                }),
            );
        let control = div()
            .relative()
            .child(auth::input_row(
                cx,
                self.server_input().clone(),
                Some(chevron.into_any_element()),
                problem.is_some(),
            ))
            .child(
                canvas(move |bounds, _, _| recorded.set(bounds), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            );
        auth::field(cx, diddy_i18n::t!("Homeserver"), control, problem)
    }

    /// The picker menu of [`SERVERS`], narrowed to what is typed.
    fn render_server_menu(&mut self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let menu = self.server_menu();
        if !menu.open {
            return None;
        }
        let field = menu.field.get();
        let typed = self.server_input().read(cx).value().to_string();
        let servers = matching_servers(&SERVERS, &typed);
        if servers.is_empty() {
            return None;
        }
        let (position, width) = menu_placement(field);
        let this = cx.weak_entity();
        let dismiss = this.clone();
        let mut menu = ContextMenu::new(position, move |_, cx| {
            dismiss
                .update(cx, |this, cx| {
                    this.server_menu().open = false;
                    cx.notify();
                })
                .ok();
        })
        .width(width);
        for server in servers {
            let this = this.clone();
            menu = menu.item(server, None, false, move |_, window, cx| {
                this.update(cx, |this, cx| {
                    this.server_menu().open = false;
                    this.server_input().update(cx, |input, cx| {
                        input.set_value(server, window, cx);
                        cx.emit(InputEvent::Change);
                    });
                    cx.notify();
                })
                .ok();
            });
        }
        Some(menu)
    }
}

impl ServerPicker for LoginView {
    fn server_menu(&mut self) -> &mut ServerMenu {
        &mut self.server_menu
    }

    fn server_input(&self) -> &Entity<TextInput> {
        &self.homeserver
    }
}

impl oauth::BrowserView for LoginView {
    fn browser_wait(&mut self) -> &mut oauth::BrowserWait {
        &mut self.browser_wait
    }
}

/// The longest side of a provider's logo, for a button on a 2× screen.
const ICON_SIDE: u32 = 64;

/// The server and the Matrix ID this account was signed in with last, which its entry in the
/// list of accounts keeps after signing out.
fn last_sign_in(accounts: Vec<ConnectionProfile>) -> Option<(String, String)> {
    let account = accounts.into_iter().find(|account| account.current)?;
    (!account.server.is_empty()).then(|| (account.server, account.user_id.unwrap_or_default()))
}

// Comparing text would miss edits that were undone while the lookup ran.
fn can_autofill(before: [u64; 3], now: [u64; 3]) -> bool {
    before == now
}

pub struct LoginView {
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    busy: bool,
    problem: Option<Problem>,
    /// What the homeserver offers; `None` until known, which shows the
    /// password form so that nothing is ever locked away.
    options: Option<LoginOptions>,
    /// The lookup for the homeserver as currently typed; `None` until the
    /// view is first shown.
    discovery: Option<Task<()>>,
    /// Looks up who was signed in last; `None` until the view is first shown.
    filling: Option<Task<()>>,
    browser_wait: oauth::BrowserWait,
    _window_activation: Subscription,
    /// Identity provider logos by URL; `None` while loading or if the
    /// server did not serve one, which leaves the button without a picture.
    provider_icons: HashMap<String, Option<Arc<RenderImage>>>,
    /// The homeserver picker's list.
    server_menu: ServerMenu,
}

pub(super) struct CreateAccount {
    pub homeserver: String,
}

impl EventEmitter<CreateAccount> for LoginView {}

/// "Forget Password?": open the reset page for this homeserver.
pub(super) struct ResetPassword {
    pub homeserver: String,
    /// The username field when it holds an email address.
    pub email: String,
}

impl EventEmitter<ResetPassword> for LoginView {}

impl LoginView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // The sign-in inputs sit in the grey rows of [`auth`], so they draw
        // only their text.
        let homeserver = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder(diddy_i18n::t!("Homeserver, e.g. matrix.org"))
                .default_value(
                    cx.try_global::<crate::DefaultHomeserver>()
                        .map_or_else(|| "matrix.org".to_owned(), |server| server.0.clone()),
                )
                .bare(true)
                .text_size(15.)
        });
        let username = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Username)
                .placeholder(diddy_i18n::t!("alex or @alex:example.org"))
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Password)
                .placeholder(diddy_i18n::t!("Password"))
                .masked(true)
                .bare(true)
                .text_size(15.)
        });

        // The homeserver is prefilled, so most people start with the username.
        focus::offer(&username.focus_handle(cx), window, cx);

        for input in [&homeserver, &username, &password] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.press_enter(window, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&homeserver, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // A browser login for the previous server is moot.
                this.cancel_browser_login(cx);
                this.problem = None;
                this.discover(oauth::DISCOVERY_DELAY, cx);
            }
        })
        .detach();
        for (input, field) in [(&username, Field::Username), (&password, Field::Password)] {
            cx.subscribe(input, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && problem_at(&this.problem, field).is_some()
                {
                    this.problem = None;
                    cx.notify();
                }
            })
            .detach();
        }

        cx.on_release(|this, cx| {
            for (_, icon) in this.provider_icons.drain() {
                if let Some(image) = icon {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();

        Self {
            homeserver,
            username,
            password,
            busy: false,
            problem: None,
            options: None,
            discovery: None,
            filling: None,
            browser_wait: oauth::BrowserWait::default(),
            _window_activation: oauth::watch_window(window, cx),
            provider_icons: HashMap::new(),
            server_menu: ServerMenu::default(),
        }
    }

    fn input_versions(&self, cx: &App) -> [u64; 3] {
        [&self.homeserver, &self.username, &self.password]
            .map(|input| input.read(cx).content_version())
    }

    /// Fills in who was signed in last, unless something was typed meanwhile,
    /// and then asks the server.
    fn fill_in(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let before = self.input_versions(cx);
        let accounts = AppState::global(cx).read(cx).core().connection_profiles();
        self.filling = Some(cx.spawn_in(window, async move |this, cx| {
            let last = accounts.await.ok().and_then(last_sign_in);
            this.update_in(cx, |this, window, cx| {
                let untouched = can_autofill(before, this.input_versions(cx));
                if let Some((server, user_id)) = last.filter(|_| untouched) {
                    this.set_homeserver(&server, window, cx);
                    this.username
                        .update(cx, |input, cx| input.set_value(user_id, window, cx));
                    if this.username.focus_handle(cx).contains_focused(window, cx) {
                        this.focus(window, cx);
                    }
                }
                if this.discovery.is_none() {
                    this.discover(Duration::ZERO, cx);
                }
            })
            .ok();
        }));
    }

    /// Asks the homeserver again, which may be reached in another way now.
    pub(super) fn ask_again(&mut self, cx: &mut Context<Self>) {
        self.discover(Duration::ZERO, cx);
    }

    /// Asks the homeserver (after `delay`) whether it offers browser login
    /// and whether passwords still work.
    fn discover(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.options = None;
        self.server_menu.problem = None;
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            // A failed lookup leaves the password form, so nothing is ever
            // locked away.
            |this, options, cx| {
                let server = oauth::server_label(this.homeserver.read(cx).value());
                this.server_menu.problem = match &options {
                    Ok(options) => no_known_sign_in(options),
                    Err(error) => Some(auth::request_problem(error, &server).message),
                };
                this.options = options.ok();
                this.load_provider_icons(cx);
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// The buttons that continue in the browser, one per identity provider.
    fn browser_buttons(&self) -> Vec<BrowserButton> {
        self.options
            .as_ref()
            .map(oauth::browser_buttons)
            .unwrap_or_default()
    }

    fn password_login_offered(&self) -> bool {
        oauth::password_login_offered(self.options.as_ref())
    }

    /// Fetches the logos of the identity providers not asked for yet.
    fn load_provider_icons(&mut self, cx: &mut Context<Self>) {
        let core = AppState::global(cx).read(cx).core().clone();
        for url in self
            .browser_buttons()
            .into_iter()
            .filter_map(|button| button.icon_url)
        {
            if self.provider_icons.contains_key(&url) {
                continue;
            }
            self.provider_icons.insert(url.clone(), None);
            let request = core.fetch_login_icon(url.clone());
            cx.spawn(async move |this, cx| {
                let image = match request.await {
                    Ok(bytes) => crate::media_decoder::still(bytes, ICON_SIDE, cx)
                        .await
                        .map(|frame| Arc::new(RenderImage::new(vec![frame]))),
                    Err(err) => {
                        tracing::debug!("loading the provider logo {url} failed: {err:#}");
                        None
                    }
                };
                this.update(cx, |this, cx| {
                    this.provider_icons.insert(url, image);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn start_browser_login(&mut self, login: BrowserLogin, cx: &mut Context<Self>) {
        if self.busy || self.browser_wait.is_waiting() {
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        if homeserver.is_empty() {
            self.server_menu.problem = Some(diddy_i18n::t!("Enter a homeserver.").into());
            cx.notify();
            return;
        }
        self.browser_wait.begin();
        self.problem = None;
        self.server_menu.problem = None;
        cx.notify();
        let done = |this: &mut Self, result: anyhow::Result<bool>, cx: &mut Context<Self>| {
            // Success switches the app to the signed-in view.
            if let Err(err) = result {
                let server = oauth::server_label(this.homeserver.read(cx).value());
                let problem = auth::request_problem(&format!("{err:#}"), &server);
                this.server_menu
                    .place_problem(problem, true, &mut this.problem);
            }
        };
        match login {
            BrowserLogin::OAuth => oauth::start(
                OAuthLoginRequest {
                    homeserver,
                    create_account: false,
                },
                cx,
                done,
            ),
            BrowserLogin::Sso(provider) => oauth::start_sso(
                SsoLoginRequest {
                    homeserver,
                    provider,
                },
                cx,
                done,
            ),
        }
    }

    fn cancel_browser_login(&mut self, cx: &mut App) {
        if self.browser_wait.is_waiting() {
            oauth::cancel(cx);
        }
    }

    /// Pre-fills the homeserver, for an account added for that server.
    pub(super) fn set_homeserver(
        &mut self,
        server: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.homeserver
            .update(cx, |input, cx| input.set_value(server, window, cx));
    }

    pub(super) fn reset_password_field(
        &self,
        reset: PasswordReset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.password.update(cx, |input, cx| {
            input.set_value(reset.value, window, cx);
            if input.is_masked() != reset.masked {
                input.toggle_masked(cx);
            }
        });
    }

    /// Puts the cursor into the first field left to fill in.
    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        let input = if self.username.read(cx).value().is_empty() {
            &self.username
        } else {
            &self.password
        };
        focus::offer(&input.focus_handle(cx), window, cx);
    }

    /// Enter in a field: on to the next empty one, else sign in.
    fn press_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let in_server = self
            .homeserver
            .focus_handle(cx)
            .contains_focused(window, cx);
        if in_server && self.username.read(cx).value().trim().is_empty() {
            window.focus(&self.username.focus_handle(cx), cx);
            return;
        }
        // The keyboard of a phone says "Next" there.
        let in_name = self.username.focus_handle(cx).contains_focused(window, cx);
        if in_name
            && crate::native::native(cx).is_some()
            && !self.username.read(cx).value().trim().is_empty()
            && self.password.read(cx).value().is_empty()
            && self.password_login_offered()
        {
            window.focus(&self.password.focus_handle(cx), cx);
            return;
        }
        self.submit(window, cx);
    }

    fn show_problem(&mut self, problem: Problem, window: &mut Window, cx: &mut Context<Self>) {
        let field = self
            .server_menu
            .place_problem(problem, true, &mut self.problem);
        let input = match field {
            Field::Server => Some(&self.homeserver),
            Field::Username => Some(&self.username),
            Field::Password => Some(&self.password),
            _ => None,
        };
        if let Some(input) = input {
            window.focus(&input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.browser_wait.is_waiting() {
            return;
        }
        // Servers without passwords have nothing to submit but the browser.
        // With several identity providers, Enter takes the first, the one
        // on top.
        if !self.password_login_offered() {
            if let Some(button) = self.browser_buttons().into_iter().next() {
                self.start_browser_login(button.login, cx);
            }
            return;
        }
        let request = LoginRequest {
            homeserver: self.homeserver.read(cx).value().to_string(),
            username: self.username.read(cx).value().to_string(),
            password: self.password.read(cx).value().to_string(),
        };
        if let Some(problem) = missing_field(&request) {
            return self.show_problem(problem, window, cx);
        }

        self.busy = true;
        self.problem = None;
        cx.notify();

        let server = oauth::server_label(&request.homeserver);
        let login = AppState::global(cx).read(cx).core().login(request);
        cx.spawn_in(window, async move |this, cx| {
            let result = login.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                if let Err(err) = result {
                    let problem = auth::login_problem(&format!("{err:#}"), &server);
                    this.show_problem(problem, window, cx);
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn username_field(&self, cx: &mut Context<Self>) -> Div {
        let problem = problem_at(&self.problem, Field::Username);
        let input = auth::input_row(cx, self.username.clone(), None, problem.is_some());
        auth::field(cx, diddy_i18n::t!("Username or email"), input, problem)
    }

    fn password_field(&self, cx: &mut Context<Self>) -> Div {
        let masked = self.password.read(cx).is_masked();
        let eye = IconButton::new(
            "password-eye",
            if masked { Icon::EyeBlind } else { Icon::Eye },
            if masked {
                diddy_i18n::t!("Show password")
            } else {
                diddy_i18n::t!("Hide password")
            },
        )
        .on_click({
            let password = self.password.clone();
            move |_, _, cx| password.update(cx, |input, cx| input.toggle_masked(cx))
        });
        let link = auth::text_link(
            cx,
            "forget-password",
            diddy_i18n::t!("Forgot password?"),
            self.busy,
            cx.listener(|this, _, _, cx| {
                if this.busy || this.browser_wait.is_waiting() {
                    return;
                }
                this.problem = None;
                cx.emit(ResetPassword {
                    homeserver: this.homeserver.read(cx).value().trim().to_owned(),
                    email: normalize_reset_email(this.username.read(cx).value())
                        .unwrap_or_default(),
                });
            }),
        );
        let problem = problem_at(&self.problem, Field::Password);
        let control = auth::input_row(
            cx,
            self.password.clone(),
            Some(eye.into_any_element()),
            problem.is_some(),
        );
        v_flex()
            .gap(px(4.))
            .child(auth::field(
                cx,
                diddy_i18n::t!("Password"),
                control,
                problem,
            ))
            .child(h_flex().justify_end().child(link))
    }

    fn browser_column(&self, password_form: bool, cx: &mut Context<Self>) -> Option<Div> {
        let buttons = self.browser_buttons();
        if buttons.is_empty() {
            return None;
        }
        let mut column = v_flex().gap(px(8.));
        for (index, button) in buttons.into_iter().enumerate() {
            let icon = button
                .icon_url
                .as_ref()
                .and_then(|url| self.provider_icons.get(url).cloned().flatten());
            let login = button.login;
            let mut element = Button::new(("login-browser", index), button.label)
                .disabled(self.busy)
                .large()
                .on_click(
                    cx.listener(move |this, _, _, cx| this.start_browser_login(login.clone(), cx)),
                );
            if let Some(icon) = icon {
                element = element.before_image(icon);
            }
            // With the password form above, the browser is the alternative.
            element = if password_form || index > 0 {
                element.secondary()
            } else {
                element.primary()
            };
            column = column.child(element);
        }
        Some(column)
    }
}

/// What a server offers no known way to sign in with gets said, with the
/// password form left to try.
fn no_known_sign_in(options: &LoginOptions) -> Option<SharedString> {
    (!options.password && !options.oauth && !options.sso).then(|| {
        diddy_i18n::t!(
            "This server lists no sign-in method Diddy knows. You can still try your password."
        )
        .into()
    })
}

/// The first field left empty.
fn missing_field(request: &LoginRequest) -> Option<Problem> {
    if request.homeserver.trim().is_empty() {
        Some(Problem::new(
            Field::Server,
            diddy_i18n::t!("Enter a homeserver."),
        ))
    } else if request.username.trim().is_empty() {
        Some(Problem::new(
            Field::Username,
            diddy_i18n::t!("Enter your username."),
        ))
    } else if request.password.is_empty() {
        Some(Problem::new(
            Field::Password,
            diddy_i18n::t!("Enter your password."),
        ))
    } else {
        None
    }
}

impl Render for LoginView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Not in `new`: the view also exists while a saved session is being
        // restored, and that must not contact the default homeserver.
        if self.filling.is_none() {
            self.fill_in(window, cx);
            // The focus set in `new` is gone again by the time the page
            // shows: without this, typing does nothing until a click.
            if !cx.try_global::<IntroOpen>().is_some_and(|open| open.0) {
                self.focus(window, cx);
            }
        }
        let muted = cx.theme().muted_foreground;
        let waiting = self.browser_wait.is_waiting();
        let password_form = self.password_login_offered();

        let mut content = v_flex()
            .gap(px(16.))
            .child(self.server_section(diddy_i18n::t!("Sign in on"), cx));
        if waiting {
            content = content.child(oauth::waiting(
                &self.browser_wait,
                "login-browser-reopen",
                "login-browser-cancel",
                muted,
                cx,
            ));
        } else {
            if password_form {
                content = content
                    .child(self.username_field(cx))
                    .child(self.password_field(cx))
                    .children(
                        problem_at(&self.problem, Field::Form)
                            .map(|problem| auth::problem_line(cx, problem)),
                    )
                    .child(
                        Button::new("login", diddy_i18n::t!("Log In"))
                            .primary()
                            .large()
                            .loading(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    );
            }
            if let Some(browser) = self.browser_column(password_form, cx) {
                // The divider only between the password form and the browser.
                if password_form {
                    content = content.child(auth::or_divider(cx));
                }
                content = content.child(browser);
            }
            if !password_form {
                content = content.children(
                    problem_at(&self.problem, Field::Form)
                        .map(|problem| auth::problem_line(cx, problem)),
                );
            }
        }
        let create = auth::text_link(
            cx,
            "create-account",
            diddy_i18n::t!("Create an account"),
            self.busy || waiting,
            cx.listener(|this, _, _, cx| {
                if !this.busy && !this.browser_wait.is_waiting() {
                    cx.emit(CreateAccount {
                        homeserver: this.homeserver.read(cx).value().to_owned(),
                    });
                }
            }),
        );
        content = content.child(auth::question(cx, diddy_i18n::t!("New here?"), create));
        // A browser decides itself how it connects.
        #[cfg(not(target_family = "wasm"))]
        {
            let proxy = auth::text_link(
                cx,
                "sign-in-proxy",
                diddy_i18n::t!("Use a proxy"),
                self.busy || waiting,
                |_, window, cx| window.dispatch_action(Box::new(super::proxy::OpenProxy), cx),
            );
            let question = diddy_i18n::t!("Server blocked?");
            content = content.child(auth::question(cx, question, proxy));
        }

        auth::page(cx, diddy_i18n::t!("Welcome to Diddy"), content)
            .children(self.render_server_menu(cx))
    }
}

pub(super) struct PasswordReset {
    value: &'static str,
    masked: bool,
}

// The login form outlives logout. Only entering a session commits a sign-in,
// including when the user left the password form for a browser or registration.
pub(super) fn password_reset(was_logged_in: bool, logged_in: bool) -> Option<PasswordReset> {
    (!was_logged_in && logged_in).then_some(PasswordReset {
        value: "",
        masked: true,
    })
}

#[cfg(test)]
mod tests {
    const SAMPLE: [&str; 5] = [
        "conv.example",
        "matrix.org",
        "two.example",
        "three.org",
        "five.example",
    ];
    use super::*;
    use gpui::size;

    #[test]
    fn only_a_pristine_login_accepts_the_last_account() {
        // The default server already has a version when the lookup starts.
        let initial = [1, 0, 0];
        assert!(can_autofill(initial, initial));
        assert!(!can_autofill(initial, [1, 0, 1]), "password first");
        assert!(!can_autofill(initial, [1, 2, 0]), "username erased");
        assert!(!can_autofill(initial, [3, 0, 0]), "server restored");
    }

    #[test]
    fn signing_out_returns_to_an_empty_masked_password() {
        // Password, browser and registration all report the same session change.
        let mut field = ("revealed password", false);
        for (before, after) in [(false, true), (true, true), (true, false)] {
            if let Some(reset) = password_reset(before, after) {
                field = (reset.value, reset.masked);
            }
            assert_eq!(field, ("", true));
        }
    }

    #[test]
    fn failed_sign_in_leaves_the_password_editable() {
        assert!(password_reset(false, false).is_none());
        assert!(password_reset(true, true).is_none());
        assert!(password_reset(true, false).is_none());
    }

    #[test]
    fn the_last_sign_in_is_the_one_of_the_account_on_screen() {
        let account = |id: &str, server: &str, user_id: Option<&str>| ConnectionProfile {
            id: id.into(),
            name: String::new(),
            server: server.into(),
            user_id: user_id.map(str::to_owned),
            signed_in: false,
            original: id == "main",
            current: id == "here",
        };
        let other = account("main", "matrix.org", Some("@bob:matrix.org"));
        let here = |server, user_id| vec![other.clone(), account("here", server, user_id)];
        assert_eq!(
            last_sign_in(here("example.org", Some("@alice:example.org"))),
            Some(("example.org".into(), "@alice:example.org".into()))
        );
        // Added for a server, and never signed in.
        assert_eq!(
            last_sign_in(here("example.org", None)),
            Some(("example.org".into(), String::new()))
        );
        assert_eq!(last_sign_in(here("", None)), None);
        assert_eq!(last_sign_in(vec![other]), None);
    }

    #[test]
    fn the_list_opens_under_the_field_at_its_width() {
        let field = Bounds::new(point(px(100.), px(200.)), size(px(370.), px(48.)));
        let (position, width) = menu_placement(field);
        assert_eq!((position.x, position.y), (px(100.), px(252.)));
        assert_eq!(width, px(370.));
    }

    #[test]
    fn the_list_is_full_for_empty_text_and_for_a_picked_server() {
        assert_eq!(matching_servers(&SAMPLE, ""), SAMPLE);
        assert_eq!(matching_servers(&SAMPLE, "  "), SAMPLE);
        assert_eq!(matching_servers(&SAMPLE, "matrix.org"), SAMPLE);
        assert_eq!(matching_servers(&SAMPLE, " Matrix.org "), SAMPLE);
        assert_eq!(matching_servers(&SAMPLE, "https://five.example"), SAMPLE);
    }

    #[test]
    fn typing_narrows_the_list_to_servers_that_contain_the_text() {
        assert_eq!(matching_servers(&SAMPLE, "matrix"), ["matrix.org"]);
        assert_eq!(matching_servers(&SAMPLE, "MATR"), ["matrix.org"]);
        assert_eq!(
            matching_servers(&SAMPLE, "org"),
            ["matrix.org", "three.org"]
        );
        assert_eq!(matching_servers(&SAMPLE, "https://conv"), ["conv.example"]);
        assert!(matching_servers(&SAMPLE, "nothing.example").is_empty());
    }

    #[test]
    fn browser_login_failure_expands_the_server_field() {
        let mut menu = ServerMenu::default();
        let mut form = None;
        let problem = auth::request_problem("Could not connect to the homeserver.", "example.org");
        let message = problem.message.clone();
        assert_eq!(menu.place_problem(problem, true, &mut form), Field::Server);
        assert!(menu.shows_field("example.org"));
        assert_eq!(menu.problem, Some(message));
        assert!(form.is_none());
    }

    #[test]
    fn the_server_is_one_line_until_it_is_changed_or_wrong() {
        let mut menu = ServerMenu::default();
        assert!(!menu.shows_field("matrix.org"));
        menu.expanded = true;
        assert!(menu.shows_field("matrix.org"));
        assert!(ServerMenu::default().shows_field(""));

        let mut menu = ServerMenu {
            problem: Some("no answer".into()),
            ..Default::default()
        };
        assert!(menu.shows_field("matrix.orgg"));
        // Correcting it takes the problem away with the first key.
        menu.problem = None;
        assert!(menu.shows_field("matrix.or"));
    }

    #[test]
    fn the_first_empty_field_is_named() {
        let request = |homeserver: &str, username: &str, password: &str| LoginRequest {
            homeserver: homeserver.into(),
            username: username.into(),
            password: password.into(),
        };
        let field = |r: LoginRequest| missing_field(&r).map(|problem| problem.field);
        assert_eq!(field(request(" ", "", "")), Some(Field::Server));
        assert_eq!(field(request("a", " ", "")), Some(Field::Username));
        assert_eq!(field(request("a", "b", "")), Some(Field::Password));
        assert_eq!(field(request("a", "b", "c")), None);
    }
}
