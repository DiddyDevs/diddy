//! The window: it gives clicks and server updates to [`Flow`], does what that
//! answers and draws the result.

mod dialogs;
mod login;
mod room;
mod sidebar;

use std::collections::BTreeSet;

use async_channel::Sender;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable as _, FollowMode, KeyBinding,
    ListAlignment, ListState, Task, UniformListScrollHandle, Window, WindowOptions, actions, div,
    px,
};
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen_futures::spawn_local;

use crate::components::{InputEvent, TextInput};
use crate::matrix::{self, Command, Status, Update};
use crate::rules::flow::{Effect, Event, Flow, Phase, Secret};
use crate::rules::keys::{self, Action};
use crate::rules::rooms::{self, Room, Step};
use crate::rules::timeline::{self, Change, Message, Row};
use crate::rules::{homeserver, session};
use crate::theme::{self, ActiveTheme as _, fs};
use crate::{assets, browser, components};

/// Below this width the list and the room take turns.
const NARROW: f32 = 700.;
/// Rows from the top at which older messages are asked for.
const PAGE_WITHIN: usize = 6;
/// With fewer messages than this more are asked for without scrolling.
const FILL: usize = 30;

actions!(
    diddy,
    [
        Search,
        NextRoom,
        PreviousRoom,
        NextUnreadRoom,
        PreviousUnreadRoom
    ]
);

#[wasm_bindgen(start)]
pub fn start() {
    gpui_platform::web_init();
    gpui_platform::single_threaded_web()
        .with_assets(assets::DiddyAssets)
        .run(|cx: &mut App| {
            let fonts = [
                &include_bytes!("../../../../assets/fonts/Inter-Regular.ttf")[..],
                include_bytes!("../../../../assets/fonts/Inter-Medium.ttf"),
                include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf"),
                include_bytes!("../../../../assets/fonts/Inter-Bold.ttf"),
            ];
            let fonts = fonts.map(std::borrow::Cow::Borrowed).to_vec();
            if let Err(err) = cx.text_system().add_fonts(fonts) {
                tracing::error!("cannot load the fonts: {err}");
            }
            let mac = browser::is_mac();
            components::init(cx, mac);
            bind_keys(cx, mac);
            let opened = cx.open_window(WindowOptions::default(), |window, cx| {
                theme::follow(window, cx);
                cx.new(|cx| Diddy::new(window, cx))
            });
            cx.spawn(async move |_| {
                if let Err(err) = opened.await {
                    tracing::error!("cannot open the window: {err:#}");
                }
            })
            .detach();
        });
}

fn bind_keys(cx: &mut App, mac: bool) {
    cx.bind_keys(keys::bindings(mac).map(|(keys, action)| match action {
        Action::Search => KeyBinding::new(keys, Search, None),
        Action::NextRoom => KeyBinding::new(keys, NextRoom, None),
        Action::PreviousRoom => KeyBinding::new(keys, PreviousRoom, None),
        Action::NextUnreadRoom => KeyBinding::new(keys, NextUnreadRoom, None),
        Action::PreviousUnreadRoom => KeyBinding::new(keys, PreviousUnreadRoom, None),
    }));
}

struct Inputs {
    server: Entity<TextInput>,
    username: Entity<TextInput>,
    password: Entity<TextInput>,
    search: Entity<TextInput>,
    composer: Entity<TextInput>,
    recovery: Entity<TextInput>,
}

pub struct Diddy {
    flow: Flow,
    inputs: Inputs,
    focus: FocusHandle,
    updates: Sender<Update>,
    session: Option<matrix::Session>,
    watch: Option<matrix::Watch>,
    room: Option<matrix::OpenRoom>,
    rooms: Vec<Room>,
    rooms_loaded: bool,
    status: Status,
    messages: Vec<Message>,
    /// The timeline shows the room's beginning.
    at_start: bool,
    rows: Vec<Row>,
    list: ListState,
    room_list: UniformListScrollHandle,
    /// The newest message is on screen.
    at_bottom: bool,
    /// The server field was typed into: `config.json` must not replace it.
    server_typed: bool,
    _listener: Task<()>,
}

impl Diddy {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |window: &mut Window, cx: &mut Context<Self>, placeholder: &str| {
            let placeholder = placeholder.to_owned();
            cx.new(|cx| {
                TextInput::new(window, cx)
                    .placeholder(placeholder)
                    .bare(true)
            })
        };
        let server = field(window, cx, diddy_i18n::t!("Homeserver, e.g. matrix.org"));
        let username = field(window, cx, diddy_i18n::t!("alex or @alex:example.org"));
        let password = field(window, cx, diddy_i18n::t!("Password"));
        password.update(cx, |input, cx| input.toggle_masked(cx));
        let search = field(window, cx, diddy_i18n::t!("Search rooms"));
        let recovery = field(window, cx, diddy_i18n::t!("Recovery key or passphrase"));
        recovery.update(cx, |input, cx| input.toggle_masked(cx));
        let composer = cx.new(|cx| TextInput::new(window, cx).bare(true).multiline(true));
        server.update(cx, |input, cx| {
            input.set_value(homeserver::DEFAULT, window, cx);
        });

        for input in [&server, &username, &password] {
            cx.subscribe_in(input, window, Self::on_login_input)
                .detach();
        }
        cx.subscribe_in(
            &composer,
            window,
            |this, input, event, window, cx| match event {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_owned();
                    this.event(Event::Typed(text), window, cx);
                }
                InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                _ => {}
            },
        )
        .detach();
        cx.subscribe_in(&search, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&recovery, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit_recovery(window, cx);
            }
        })
        .detach();
        cx.observe_window_activation(window, |this, window, cx| this.look(window, cx))
            .detach();

        let (updates, received) = async_channel::unbounded();
        let listener = cx.spawn_in(window, async move |this, cx| {
            while let Ok(update) = received.recv().await {
                if this
                    .update_in(cx, |this, window, cx| this.update(update, window, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        let list = ListState::new(0, ListAlignment::Bottom, px(600.));
        list.set_follow_mode(FollowMode::Tail);
        let view = cx.weak_entity();
        list.set_scroll_handler(move |scroll, window, cx| {
            let at_bottom = !scroll.is_scrolled || scroll.is_following_tail;
            let near_top = scroll.visible_range.start <= PAGE_WITHIN;
            let view = view.clone();
            // The list is borrowed while it calls.
            window.defer(cx, move |window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.at_bottom = at_bottom;
                    this.look(window, cx);
                    if near_top {
                        this.event(Event::PageWanted { scrolled: true }, window, cx);
                    }
                });
            });
        });

        let (flow, effects) = Flow::start();
        let mut this = Self {
            flow,
            inputs: Inputs {
                server,
                username,
                password,
                search,
                composer,
                recovery,
            },
            focus: cx.focus_handle(),
            updates,
            session: None,
            watch: None,
            room: None,
            rooms: Vec::new(),
            rooms_loaded: false,
            status: Status::default(),
            messages: Vec::new(),
            at_start: false,
            rows: Vec::new(),
            list,
            room_list: UniformListScrollHandle::new(),
            at_bottom: true,
            server_typed: false,
            _listener: listener,
        };
        this.fetch_config(window, cx);
        for effect in effects {
            this.perform(effect, window, cx);
        }
        this
    }

    /// The server may name the homeserver its users sign in to.
    fn fetch_config(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let config = browser::fetch_text("config.json").await;
            let server = homeserver::from_config(config.as_deref());
            let _ = this.update_in(cx, |this, window, cx| {
                if !this.server_typed {
                    this.inputs.server.update(cx, |input, cx| {
                        input.set_value(server, window, cx);
                    });
                }
            });
        })
        .detach();
    }

    fn on_login_input(
        &mut self,
        input: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                self.server_typed |= *input == self.inputs.server;
                self.event(Event::LoginEdited, window, cx);
            }
            InputEvent::PressEnter { .. } => {
                // Enter in the server field goes on to the rest of the form.
                if *input == self.inputs.server && self.inputs.username.read(cx).value().is_empty()
                {
                    let next = self.inputs.username.focus_handle(cx);
                    window.focus(&next, cx);
                } else {
                    self.submit_login(window, cx);
                }
            }
            _ => {}
        }
    }

    fn submit_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = |input: &Entity<TextInput>| input.read(cx).value().to_owned();
        let event = Event::LoginSubmitted {
            server: value(&self.inputs.server),
            username: value(&self.inputs.username),
            password: Secret(value(&self.inputs.password)),
        };
        self.event(event, window, cx);
    }

    fn submit_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = Secret(self.inputs.recovery.read(cx).value().to_owned());
        self.event(Event::RecoverySubmitted(typed), window, cx);
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.inputs.composer.read(cx).value().to_owned();
        self.event(Event::Send(text), window, cx);
    }

    /// Hands `event` to the flow and does what it asks for.
    fn event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        for effect in self.flow.on(event) {
            self.perform(effect, window, cx);
        }
        cx.notify();
    }

    /// An event of work that runs on its own.
    fn later(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
        work: impl Future<Output = Event> + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let event = work.await;
            let _ = this.update_in(cx, |this, window, cx| this.event(event, window, cx));
        })
        .detach();
    }

    fn perform(&mut self, effect: Effect, window: &mut Window, cx: &mut Context<Self>) {
        match effect {
            Effect::Unlock => self.later(window, cx, async {
                if !browser::lock().await {
                    return Event::Refused;
                }
                // Before any store is opened: nothing holds the old ones now.
                browser::empty_trash().await;
                Event::Unlocked {
                    stored: browser::saved_session().is_some(),
                    ended: browser::take_ended(),
                }
            }),
            Effect::Restore => self.restore(window, cx),
            Effect::Login {
                homeserver,
                username,
                password,
            } => self.login(homeserver, username, password, window, cx),
            Effect::OpenRoom { room, ticket } => self.open_room(&room, ticket, window, cx),
            Effect::CloseRoom { .. } => {
                self.room = None;
                self.messages.clear();
                self.rows.clear();
                self.list.reset(0);
            }
            Effect::Paginate { .. } => self.tell_room(Command::Paginate),
            Effect::MarkRead { .. } => self.tell_room(Command::MarkRead),
            Effect::Send { room, text, .. } => {
                let Some(session) = self.session.clone() else {
                    return;
                };
                self.list.set_follow_mode(FollowMode::Tail);
                let updates = self.updates.clone();
                spawn_local(async move {
                    if let Err(err) = session.send(&room, &text).await {
                        tracing::warn!("cannot queue the message: {err}");
                        let _ = updates.send(Update::SendRejected { room, text }).await;
                    }
                });
            }
            Effect::Compose(text) => self.inputs.composer.update(cx, |input, cx| {
                input.set_value(text, window, cx);
            }),
            Effect::Recover(key) => {
                let Some(session) = self.session.clone() else {
                    return;
                };
                cx.spawn_in(window, async move |this, cx| {
                    let result = matrix::spawn(async move { session.recover(&key.0).await }).await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        // The key is not kept once it was taken.
                        if result.is_ok() {
                            this.inputs.recovery.update(cx, |input, cx| {
                                input.set_value("", window, cx);
                            });
                        }
                        this.event(Event::Recovered(result), window, cx);
                    });
                })
                .detach();
            }
            Effect::Leave { logout, ended } => {
                self.watch = None;
                self.room = None;
                let session = self.session.take();
                spawn_local(async move {
                    let saved = browser::saved_session();
                    if logout && let Some(session) = session {
                        session.logout().await;
                    }
                    browser::forget_session();
                    if let Some(saved) = saved {
                        browser::discard_store(&saved.store);
                    }
                    if ended {
                        browser::note_ended();
                    }
                    // The next page deletes the databases, which are still
                    // open in this one.
                    browser::reload();
                });
            }
        }
    }

    fn tell_room(&self, command: Command) {
        if let Some(room) = &self.room {
            room.tell(command);
        }
    }

    fn signed_in(&mut self, session: matrix::Session) {
        self.watch = Some(session.watch(&self.updates));
        self.session = Some(session);
    }

    fn restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let restored = match browser::saved_session() {
                Some(saved) => {
                    matrix::spawn(async move { matrix::Session::restore(&saved).await }).await
                }
                None => Err("no stored session".to_owned()),
            };
            let _ = this.update_in(cx, |this, window, cx| {
                let event = match restored {
                    Ok(session) => {
                        this.signed_in(session);
                        Event::Restored
                    }
                    Err(why) => Event::RestoreFailed(why),
                };
                this.event(event, window, cx);
            });
        })
        .detach();
    }

    fn login(
        &mut self,
        server: String,
        username: String,
        password: Secret,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(random) = browser::random() else {
            self.later(window, cx, async {
                Event::LoginFailed("this browser has no random numbers".to_owned())
            });
            return;
        };
        window.focus(&self.focus, cx);
        let store = session::store_name(random);
        // Listed for deletion until the sign-in has worked, so that a closed
        // tab or a wrong password leaves nothing behind.
        browser::discard_store(&store);
        cx.spawn_in(window, async move |this, cx| {
            let result = matrix::spawn({
                let store = store.clone();
                async move { matrix::Session::login(&server, &username, &password.0, &store).await }
            })
            .await;
            if result.is_err() {
                // Without waiting: what is still open goes on the next load.
                spawn_local(browser::empty_trash());
            }
            let _ = this.update_in(cx, |this, window, cx| {
                let event = match result {
                    Ok((session, saved)) => {
                        if browser::save_session(&saved) {
                            browser::keep_store(&store);
                        }
                        this.inputs.password.update(cx, |input, cx| {
                            input.set_value("", window, cx);
                        });
                        this.signed_in(session);
                        Event::LoggedIn
                    }
                    Err(error) => Event::LoginFailed(error),
                };
                this.event(event, window, cx);
            });
        })
        .detach();
    }

    fn open_room(&mut self, room: &str, ticket: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.messages.clear();
        self.rows.clear();
        self.list.reset(0);
        self.list.set_follow_mode(FollowMode::Tail);
        self.at_bottom = true;
        self.at_start = false;
        let Some(session) = &self.session else {
            return;
        };
        self.room = Some(session.open(room, ticket, &self.updates));
        let name = self
            .rooms
            .iter()
            .find(|other| other.id == room)
            .map(|room| room.name.clone());
        self.inputs.composer.update(cx, |input, cx| {
            let placeholder = match name {
                Some(name) => {
                    let name = name.chars().take(30).collect::<String>();
                    diddy_i18n::t!("Message {{name}}", name = name)
                }
                None => diddy_i18n::t!("Send a message...").to_owned(),
            };
            input.set_placeholder(placeholder, cx);
        });
        let composer = self.inputs.composer.focus_handle(cx);
        window.focus(&composer, cx);
    }

    fn update(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Rooms(rooms) => {
                self.rooms = rooms;
                self.set_title(window);
                self.rooms_changed(window, cx);
            }
            Update::RoomsLoaded => {
                self.rooms_loaded = true;
                self.rooms_changed(window, cx);
            }
            Update::Status(status) => self.status = status,
            Update::NeedsRecovery(needed) => self.event(Event::NeedsRecovery(needed), window, cx),
            Update::SessionEnded => self.event(Event::SessionEnded, window, cx),
            Update::Messages {
                ticket,
                messages,
                at_start,
            } => {
                if self.flow.open().is_some_and(|open| open.ticket == ticket) {
                    self.messages = messages;
                    self.at_start = at_start;
                    self.rebuild_rows();
                    self.event(Event::Timeline { ticket }, window, cx);
                    self.fill(window, cx);
                }
            }
            Update::Paged {
                ticket,
                reached_start,
                failed,
            } => {
                // A room whose timeline could not be opened stops loading.
                self.event(Event::Timeline { ticket }, window, cx);
                self.event(
                    Event::PageDone {
                        ticket,
                        reached_start,
                        failed,
                    },
                    window,
                    cx,
                );
                self.rebuild_rows();
                self.fill(window, cx);
            }
            Update::SendRejected { room, text } => {
                self.event(Event::SendRejected { room, text }, window, cx);
            }
        }
        cx.notify();
    }

    fn rooms_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Before the server has told all, a missing room says nothing.
        if self.rooms_loaded {
            let ids: BTreeSet<String> = self.rooms.iter().map(|room| room.id.clone()).collect();
            self.event(Event::Rooms(ids), window, cx);
        }
    }

    /// Asks for older messages while there are too few to scroll to them.
    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.messages.len() < FILL {
            self.event(Event::PageWanted { scrolled: false }, window, cx);
        }
    }

    fn rebuild_rows(&mut self) {
        let start = self.at_start || self.flow.open().is_some_and(|open| open.reached_start);
        let rows = timeline::rows(&self.messages, start, browser::local_time, browser::now());
        for change in timeline::changes(&self.rows, &rows) {
            match change {
                Change::Splice { at, removed, added } => {
                    self.list.splice(at..at + removed, added);
                }
                Change::Update { at } => self.list.remeasure_items(at..at + 1),
            }
        }
        self.rows = rows;
    }

    fn set_title(&self, window: &mut Window) {
        window.set_window_title(&rooms::window_title(rooms::unread_total(&self.rooms)));
    }

    fn look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let looking = window.is_window_active() && self.at_bottom;
        if self.flow.session().is_some_and(|s| s.looking != looking) {
            self.event(Event::Looking(looking), window, cx);
        }
    }

    fn open(&mut self, room: String, window: &mut Window, cx: &mut Context<Self>) {
        self.event(Event::Open(room), window, cx);
        self.look(window, cx);
    }

    fn step(&mut self, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.inputs.search.read(cx).value().to_owned();
        let (group, direct) = rooms::sections(&self.rooms, &search);
        let shown: Vec<&Room> = group.into_iter().chain(direct).collect();
        let current = self.flow.open().map(|open| open.room.as_str());
        if let Some(room) = rooms::step(&shown, current, step) {
            let room = room.id.clone();
            self.open(room, window, cx);
        }
    }

    fn signed_in_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let narrow = window.viewport_size().width < px(NARROW);
        let open = self.flow.open().is_some();
        div()
            .relative()
            .flex()
            .size_full()
            .when(!narrow || !open, |el| {
                el.child(self.sidebar(narrow, window, cx))
            })
            .when(!narrow || open, |el| {
                el.child(self.room_pane(narrow, window, cx))
            })
            .children(self.dialog(cx))
            .into_any_element()
    }
}

impl Render for Diddy {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Keys need somewhere to go when no field has them.
        if window.focused(cx).is_none() {
            window.focus(&self.focus, cx);
        }
        let page = match &self.flow.phase {
            Phase::Starting => self.waiting(diddy_i18n::t!("Preparing your login …"), cx),
            Phase::Leaving => self.waiting(diddy_i18n::t!("Signing out …"), cx),
            Phase::Blocked => self.blocked(cx),
            Phase::Broken(why) => {
                let why = why.clone();
                self.broken(&why, cx)
            }
            Phase::SignedOut { notice, problem } => {
                let (notice, problem) = (notice.clone(), problem.clone());
                self.login_page(notice, problem, cx)
            }
            Phase::SigningIn { .. } => self.waiting(diddy_i18n::t!("Signing in …"), cx),
            Phase::SignedIn(_) => self.signed_in_page(window, cx),
        };
        let theme = cx.theme();
        div()
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family("Inter")
            .text_size(fs(14.))
            .on_action(cx.listener(|this, _: &Search, window, cx| {
                let search = this.inputs.search.focus_handle(cx);
                window.focus(&search, cx);
            }))
            .on_action(cx.listener(|this, _: &NextRoom, window, cx| {
                this.step(Step::Next, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousRoom, window, cx| {
                this.step(Step::Previous, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextUnreadRoom, window, cx| {
                this.step(Step::NextUnread, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousUnreadRoom, window, cx| {
                this.step(Step::PreviousUnread, window, cx);
            }))
            .child(page)
    }
}
