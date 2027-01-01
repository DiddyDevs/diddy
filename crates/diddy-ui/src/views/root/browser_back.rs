//! The browser's history follows Diddy: an entry for each step there is to go back, so that the
//! back button and gesture of a browser close a room or a sheet instead of leaving the page. The
//! page's half is `web/history.js`, the rules are in [`crate::browser_history_model`].

use gpui::{App, Context, Keystroke, Task, Window};
use wasm_bindgen::prelude::*;
use web_time::Duration;

use super::DiddyRoot;
use crate::browser_history_model::{History, Move, Step};
use crate::components::{any_menu_open, focus, sheet};
use crate::visits_model::Direction;

/// How long what was backed out of may take to go before it gets its entry back.
const SETTLE: Duration = Duration::from_millis(600);

type Popped = dyn Fn(u32);

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = diddyHistoryStart)]
    fn page_start(popped: &Closure<Popped>) -> u32;
    #[wasm_bindgen(js_name = diddyHistoryPush)]
    fn page_push(index: u32);
    #[wasm_bindgen(js_name = diddyHistoryGo)]
    fn page_go(delta: i32);
    #[wasm_bindgen(js_name = diddyHistoryGuard)]
    fn page_guard(on: bool);
}

pub(super) struct BrowserBack {
    history: History,
    /// Runs out a while after the last press.
    settle: Option<Task<()>>,
}

impl BrowserBack {
    pub(super) fn start(window: &mut Window, cx: &mut Context<DiddyRoot>) -> Self {
        let (popped, arrivals) = async_channel::unbounded::<u32>();
        let callback = Closure::<Popped>::new(move |index: u32| {
            let _ = popped.try_send(index);
        });
        let at = page_start(&callback);
        // Heard for as long as the page lives.
        callback.forget();
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(index) = arrivals.recv().await {
                let heard = this.update_in(cx, |this, window, cx| {
                    this.browser_arrived(index as usize, window, cx);
                });
                if heard.is_err() {
                    break;
                }
            }
        })
        .detach();
        Self {
            history: History::new(at as usize),
            settle: None,
        }
    }
}

fn run(steps: Vec<Step>) {
    for step in steps {
        match step {
            Step::Push(index) => page_push(index as u32),
            Step::Go(delta) => page_go(delta as i32),
        }
    }
}

/// Dialogs, menus and viewers all take Escape.
fn press_escape(window: &mut Window, cx: &mut App) {
    // Once this view is done with: what hears the key may be this view.
    window.defer(cx, |window, cx| {
        if let Ok(escape) = Keystroke::parse("escape") {
            window.dispatch_keystroke(escape, cx);
        }
    });
}

impl DiddyRoot {
    /// Tells the browser how many steps there are to go back, once a frame has shown them.
    pub(super) fn follow_back_depth(&mut self, cx: &mut Context<Self>) {
        let depth = self.back_depth(cx);
        run(self.browser_back.history.depth(depth));
        // The browser asks before a call is left with the page.
        page_guard(self.state.read(cx).calls.active_room().is_some());
    }

    fn back_depth(&self, cx: &App) -> usize {
        let phone = self.state.read(cx).phone;
        let settings = self.settings.as_ref().filter(|_| self.settings_open);
        let settings = settings.map_or(0, |settings| {
            if phone {
                settings.read(cx).back_depth()
            } else {
                1
            }
        });
        let page = usize::from(self.register.is_some() || self.reset_password.is_some());
        let page = if phone {
            self.sign_in_nav.staying(page)
        } else {
            page
        };
        let rooms = if self.workspace_shown {
            self.workspace.read(cx).back_depth(cx)
        } else {
            0
        };
        settings + page + rooms + sheet::open()
    }

    /// The browser is on another entry: by a press of back or forward, or because Diddy asked.
    fn browser_arrived(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let depth = self.back_depth(cx);
        match self.browser_back.history.popped(index, depth) {
            Some(Move::Back(times)) => {
                for _ in 0..times {
                    self.back_once(window, cx);
                }
                self.settle_later(window, cx);
            }
            // A phone goes nowhere, so the entry is left again after the next frame.
            Some(Move::Forward(times)) => {
                for _ in 0..times {
                    if self.shows_rooms(cx) && !focus::in_dialog(window) {
                        self.travel(Direction::Forward, window, cx);
                    }
                }
            }
            Some(Move::Leave(delta)) => page_go(delta as i32),
            None => {}
        }
        cx.notify();
    }

    /// Closes the topmost thing.
    fn back_once(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if any_menu_open() {
            return press_escape(window, cx);
        }
        // Not every sheet takes a key.
        if sheet::close_top(cx) {
            return;
        }
        if focus::in_dialog(window) || self.intro.is_some() {
            return press_escape(window, cx);
        }
        let phone = self.state.read(cx).phone;
        if let Some(settings) = self.settings.clone().filter(|_| self.settings_open) {
            settings.update(cx, |settings, cx| {
                if phone {
                    settings.finish_leaving(cx);
                }
                settings.go_back(window, cx);
            });
        } else if self.register.is_some() || self.reset_password.is_some() {
            self.leave_sign_in_page(window, cx);
        } else if phone {
            self.workspace.update(cx, |workspace, cx| {
                workspace.finish_leaving(window, cx);
                workspace.go_back(window, cx);
            });
        } else {
            self.travel(Direction::Back, window, cx);
        }
    }

    fn settle_later(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.browser_back.settle = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                let depth = this.back_depth(cx);
                run(this.browser_back.history.settled(depth));
            })
            .ok();
        }));
    }
}
