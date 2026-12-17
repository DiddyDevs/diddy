use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use diddy_core::{
    LoginOptions, LoginRequest, OAuthLoginRequest, SsoLoginRequest, normalize_reset_email,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, Div, Entity, EventEmitter, Focusable as _, Image,
    MouseButton, Pixels, Point, SharedString, Task, Window, canvas, div, point, px,
};

use super::oauth::{BrowserButton, BrowserLogin};
use super::{auth, oauth};
use crate::images::decodable_format;

use crate::components::{Button, ContextMenu, InputEvent, TextInput, icon, v_flex};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::ActiveTheme as _;

/// The servers the previous client offers in its homeserver picker
/// (`config.json` `homeserverList`).
const SERVERS: [&str; 5] = [
    "converser.eu",
    "matrix.org",
    "mozilla.org",
    "unredacted.org",
    "xmr.se",
];

/// The distance between the homeserver field and the list under it (folds
/// `PopOut offset={4}` in the previous client's `ServerPicker`).
const MENU_GAP: Pixels = px(4.);

/// Where the list of servers opens and how wide it is: directly under the
/// field, at its width, like the previous client's pop-out.
fn menu_placement(field: Bounds<Pixels>) -> (Point<Pixels>, Pixels) {
    (
        field.bottom_left() + point(px(0.), MENU_GAP),
        field.size.width,
    )
}

/// The servers to list for what is typed in the field. Empty text, or text
/// that is exactly a listed server (one just picked), lists all of them, so
/// the chevron always opens the full list; anything else narrows the list to
/// the servers that contain it. The previous client lists all servers
/// whatever is typed, which leaves non-matching servers in view while typing.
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
}

pub(super) trait ServerPicker: Sized + 'static {
    fn server_menu(&mut self) -> &mut ServerMenu;
    fn server_input(&self) -> &Entity<TextInput>;

    /// The homeserver row of the previous client: a text input in the grey
    /// row, with the picker chevron at its right end.
    fn homeserver_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let ServerMenu { open, field, .. } = self.server_menu();
        let (open, field) = (*open, field.clone());
        let recorded = field.clone();
        let chevron = auth::row_button(
            "homeserver-picker",
            px(32.),
            theme.ghost_hover,
            icon(Icon::ChevronBottom, px(20.)),
            cx.listener(|this, _: &ClickEvent, _, cx| {
                let menu = this.server_menu();
                let was_open = std::mem::take(&mut menu.was_open);
                menu.open = !was_open;
                cx.notify();
            }),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, _| this.server_menu().was_open = open),
        );
        auth::field(
            "Homeserver",
            div()
                .relative()
                .child(auth::input_row(
                    cx,
                    self.server_input().clone(),
                    Some(chevron.into_any_element()),
                ))
                .child(
                    canvas(move |bounds, _, _| recorded.set(bounds), |_, _, _, _| {})
                        .absolute()
                        .size_full(),
                ),
        )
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

pub struct LoginView {
    homeserver: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    busy: bool,
    error: Option<SharedString>,
    /// What the homeserver offers; `None` until known, which shows the
    /// password form so that nothing is ever locked away.
    options: Option<LoginOptions>,
    /// The lookup for the homeserver as currently typed; `None` until the
    /// view is first shown.
    discovery: Option<Task<()>>,
    /// The browser is open and Diddy waits for it.
    waiting_for_browser: bool,
    /// Identity provider logos by URL; `None` while loading or if the
    /// server did not serve one, which leaves the button without a picture.
    provider_icons: HashMap<String, Option<Arc<Image>>>,
    /// The homeserver picker's list.
    server_menu: ServerMenu,
    /// The username hint is open.
    hint_menu: Option<Point<Pixels>>,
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
                .placeholder("Homeserver, e.g. matrix.org")
                .default_value("matrix.org")
                .bare(true)
                .text_size(15.)
        });
        let username = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Username")
                .bare(true)
                .text_size(15.)
        });
        let password = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("Password")
                .masked(true)
                .bare(true)
                .text_size(15.)
        });

        // The homeserver is prefilled, so most people start with the username.
        window.focus(&username.focus_handle(cx), cx);

        for input in [&homeserver, &username, &password] {
            cx.subscribe_in(input, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit(window, cx);
                }
            })
            .detach();
        }
        cx.subscribe(&homeserver, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                // A browser login for the previous server is moot.
                this.cancel_browser_login(cx);
                this.discover(oauth::DISCOVERY_DELAY, cx);
            }
        })
        .detach();

        Self {
            homeserver,
            username,
            password,
            busy: false,
            error: None,
            options: None,
            discovery: None,
            waiting_for_browser: false,
            provider_icons: HashMap::new(),
            server_menu: ServerMenu::default(),
            hint_menu: None,
        }
    }

    /// Asks the homeserver (after `delay`) whether it offers browser login
    /// and whether passwords still work.
    fn discover(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.options = None;
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        self.discovery = Some(oauth::discover(
            homeserver,
            delay,
            cx,
            // A failed lookup leaves the password form, which also shows the
            // real error when the user submits it.
            |this, options, cx| {
                this.options = options;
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
                    Ok(bytes) => decodable_format(&bytes)
                        .map(|format| Arc::new(Image::from_bytes(format, bytes.to_vec()))),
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
        if self.busy || self.waiting_for_browser {
            return;
        }
        let homeserver = self.homeserver.read(cx).value().trim().to_owned();
        if homeserver.is_empty() {
            self.error = Some("Enter a homeserver.".into());
            cx.notify();
            return;
        }
        self.waiting_for_browser = true;
        self.error = None;
        cx.notify();
        let done = |this: &mut Self, result: anyhow::Result<bool>, cx: &mut Context<Self>| {
            this.waiting_for_browser = false;
            // Success switches the app to the signed-in view.
            if let Err(err) = result {
                this.error = Some(format!("{err:#}").into());
            }
            cx.notify();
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
        if self.waiting_for_browser {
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

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.username.focus_handle(cx), cx);
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.waiting_for_browser {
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
        if request.homeserver.trim().is_empty()
            || request.username.trim().is_empty()
            || request.password.is_empty()
        {
            self.error = Some("Please fill in all fields.".into());
            cx.notify();
            return;
        }

        self.busy = true;
        self.error = None;
        cx.notify();

        let login = AppState::global(cx).read(cx).core().login(request);
        cx.spawn_in(window, async move |this, cx| {
            let result = login.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => {
                        // The form outlives the session: after signing out it
                        // would otherwise still hold the password, one Enter
                        // away from signing back in.
                        this.password
                            .update(cx, |password, cx| password.set_value("", window, cx));
                    }
                    Err(err) => this.error = Some(format!("{err:#}").into()),
                }
                cx.notify();
            })
        })
        .detach();
    }

    fn username_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let hint = auth::row_button(
            "username-hint",
            px(26.),
            theme.ghost_hover,
            icon(Icon::Info, px(16.)),
            cx.listener(|this, event: &ClickEvent, _, cx| {
                this.hint_menu = Some(event.position());
                cx.notify();
            }),
        );
        auth::field(
            "Username",
            auth::input_row(cx, self.username.clone(), Some(hint.into_any_element())),
        )
    }

    fn password_field(&mut self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let masked = self.password.read(cx).is_masked();
        let eye = auth::row_button(
            "password-eye",
            px(26.),
            theme.ghost_hover,
            icon(if masked { Icon::EyeBlind } else { Icon::Eye }, px(16.)),
            cx.listener(|this, _, _, cx| {
                this.password
                    .update(cx, |input, cx| input.toggle_masked(cx));
                cx.notify();
            }),
        );
        let link = auth::text_link(
            "forget-password",
            "Forgot Password?",
            theme.link,
            cx.listener(|this, _, _, cx| {
                if this.busy || this.waiting_for_browser {
                    return;
                }
                this.error = None;
                cx.emit(ResetPassword {
                    homeserver: this.homeserver.read(cx).value().trim().to_owned(),
                    email: normalize_reset_email(this.username.read(cx).value())
                        .unwrap_or_default(),
                });
            }),
        );
        auth::field(
            "Password",
            v_flex()
                .gap(px(4.))
                .child(auth::input_row(
                    cx,
                    self.password.clone(),
                    Some(eye.into_any_element()),
                ))
                .child(div().flex().justify_end().child(link)),
        )
    }

    /// The username hint of the previous client (`UsernameHint`).
    fn render_hint_menu(&self, cx: &mut Context<Self>) -> Option<ContextMenu> {
        let position = self.hint_menu?;
        let server = oauth::server_label(self.homeserver.read(cx).value());
        let this = cx.weak_entity();
        let menu = ContextMenu::new(position, move |_, cx| {
            this.update(cx, |this, cx| {
                this.hint_menu = None;
                cx.notify();
            })
            .ok();
        });
        Some(
            menu.item("Username: user123", None, true, |_, _, _| {})
                .item(
                    format!("Matrix ID: @user123:{server}"),
                    None,
                    true,
                    |_, _, _| {},
                )
                .item("E-mail: user123@example.org", None, true, |_, _, _| {}),
        )
    }
}

impl Render for LoginView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Not in `new`: the view also exists while a saved session is being
        // restored, and that must not contact the default homeserver.
        if self.discovery.is_none() {
            self.discover(Duration::ZERO, cx);
        }
        // Copied out: the fields below borrow `cx` mutably.
        let danger = cx.theme().danger;
        let muted = cx.theme().muted_foreground;
        let waiting = self.waiting_for_browser;
        let password_form = self.password_login_offered();
        let label = oauth::server_label(self.homeserver.read(cx).value());

        let connections = auth::connections_button(cx);

        let buttons = self.browser_buttons();
        let browser: Option<AnyElement> = if waiting {
            Some(oauth::waiting("login-browser-cancel", muted).into_any_element())
        } else if buttons.is_empty() {
            None
        } else {
            // One button per identity provider, like the previous client's
            // `SSOLogin`.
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
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.start_browser_login(login.clone(), cx)
                    }));
                if let Some(icon) = icon {
                    element = element.before_image(icon);
                }
                // With the password form below, the browser is the alternative.
                element = if password_form {
                    element.secondary()
                } else {
                    element.primary()
                };
                column = column.child(element);
            }
            Some(column.into_any_element())
        };

        let mut fields = v_flex().gap(px(16.));
        fields = fields.child(self.username_field(cx));
        fields = fields.child(self.password_field(cx));
        fields = fields.child(
            Button::new("login", "Log In")
                .primary()
                .large()
                .loading(self.busy)
                .disabled(waiting)
                .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
        );
        fields = fields.children(
            self.error
                .clone()
                .map(|error| div().text_sm().text_color(danger).child(error)),
        );

        let mut form = v_flex()
            .gap(px(20.))
            .child(auth::heading("Log In"))
            .child(fields);
        if let Some(browser) = browser {
            // The divider only between the password form and the browser.
            if password_form {
                form = form.child(auth::or_divider(cx));
            }
            form = form.child(browser);
        }
        form = form.child(
            v_flex()
                .gap(px(8.))
                .mt(px(20.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .justify_center()
                        .text_size(px(13.))
                        .child("New here?"),
                )
                .child(
                    Button::new("create-account", create_account_label(&label))
                        .secondary()
                        .large()
                        .disabled(self.busy || waiting)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.busy && !this.waiting_for_browser {
                                cx.emit(CreateAccount {
                                    homeserver: this.homeserver.read(cx).value().to_owned(),
                                });
                            }
                        })),
                ),
        );

        let mut content = v_flex().gap(px(44.));
        content = content.child(self.homeserver_field(cx));
        content = content.child(form);

        let mut page = auth::page(cx, connections.into_any_element(), content);
        if let Some(menu) = self.render_server_menu(cx) {
            page = page.child(menu);
        }
        if let Some(menu) = self.render_hint_menu(cx) {
            page = page.child(menu);
        }
        page
    }
}

/// Keep the action on one line. The editable field above always shows the
/// full server, so avoid showing a truncated (possibly misleading) domain.
fn create_account_label(server: &str) -> String {
    if server.is_empty() || server.len() > 14 {
        "Create an account".to_owned()
    } else {
        format!("Create an account on {server}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::size;

    #[test]
    fn the_list_opens_under_the_field_at_its_width() {
        let field = Bounds::new(point(px(100.), px(200.)), size(px(370.), px(48.)));
        let (position, width) = menu_placement(field);
        assert_eq!((position.x, position.y), (px(100.), px(252.)));
        assert_eq!(width, px(370.));
    }

    #[test]
    fn the_list_is_full_for_empty_text_and_for_a_picked_server() {
        assert_eq!(matching_servers(&SERVERS, ""), SERVERS);
        assert_eq!(matching_servers(&SERVERS, "  "), SERVERS);
        assert_eq!(matching_servers(&SERVERS, "matrix.org"), SERVERS);
        assert_eq!(matching_servers(&SERVERS, " Matrix.org "), SERVERS);
        assert_eq!(matching_servers(&SERVERS, "https://xmr.se"), SERVERS);
    }

    #[test]
    fn typing_narrows_the_list_to_servers_that_contain_the_text() {
        assert_eq!(matching_servers(&SERVERS, "matrix"), ["matrix.org"]);
        assert_eq!(matching_servers(&SERVERS, "MATR"), ["matrix.org"]);
        assert_eq!(
            matching_servers(&SERVERS, "org"),
            ["matrix.org", "mozilla.org", "unredacted.org"]
        );
        assert_eq!(matching_servers(&SERVERS, "https://conv"), ["converser.eu"]);
        assert!(matching_servers(&SERVERS, "nothing.example").is_empty());
    }

    #[test]
    fn short_servers_fit_and_long_servers_are_never_cut_off() {
        for server in SERVERS {
            assert_eq!(
                create_account_label(server),
                format!("Create an account on {server}")
            );
        }
        for server in [
            "",
            "matrix.somewhere.example.org",
            "非常に長いサーバー名.example",
        ] {
            assert_eq!(create_account_label(server), "Create an account");
        }
    }
}
