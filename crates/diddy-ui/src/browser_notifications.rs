//! Notifications in a browser, where GPUI has none: `web/alerts.js` shows them through the page's
//! service worker and takes them back, sets the number on the icon of the installed web app and
//! holds the switch for notifications while Diddy is closed.

use gpui::{App, Global, SystemNotification};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};
use web_sys::js_sys::Promise;

use crate::browser_alerts_model::{self as model, Access, Offer};
use crate::settings as prefs;
use crate::state::AppState;

type Open = dyn Fn(String);
/// Sets or, with an empty subscription, removes the pusher of an account: key, gateway address and
/// subscription.
type Register = dyn Fn(String, String, String) -> Promise;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = diddyAlertClicks)]
    fn page_clicks(open: &Closure<Open>);
    #[wasm_bindgen(js_name = diddyAlertAccess)]
    fn page_access() -> String;
    #[wasm_bindgen(js_name = diddyAskAlerts)]
    fn page_ask() -> Promise;
    #[wasm_bindgen(js_name = diddyAlert)]
    fn page_alert(tag: &str, title: &str, body: &str);
    #[wasm_bindgen(js_name = diddyUnalert)]
    fn page_unalert(tag: &str);
    #[wasm_bindgen(js_name = diddyBadge)]
    fn page_badge(unread: f64);
    #[wasm_bindgen(js_name = diddyPushAvailable)]
    fn page_can_push() -> Promise;
    #[wasm_bindgen(js_name = diddyPushEnabled)]
    fn page_push_on(account: &str) -> bool;
    #[wasm_bindgen(js_name = diddySetPush)]
    fn page_set_push(account: &str, on: bool, register: &Closure<Register>) -> Promise;
    #[wasm_bindgen(js_name = diddyForgetPush)]
    fn page_forget_push(account: &str);
}

#[derive(Default)]
struct Browser {
    /// The server has a push gateway and the browser a push service.
    can_push: bool,
    /// The push switch is being changed.
    busy: bool,
    /// The last change of the switch did not work.
    failed: bool,
    badge: Option<u64>,
}

impl Global for Browser {}

/// `on_click` gets the tag of a notification the user clicked.
pub(crate) fn init(on_click: fn(&str, &mut App), cx: &mut App) {
    cx.set_global(Browser::default());
    let (clicked, clicks) = async_channel::unbounded::<String>();
    let open = Closure::<Open>::new(move |tag: String| {
        let _ = clicked.try_send(tag);
    });
    page_clicks(&open);
    // Heard for as long as the page lives.
    open.forget();
    cx.spawn(async move |cx| {
        while let Ok(tag) = clicks.recv().await {
            cx.update(|cx| on_click(&tag, cx));
        }
    })
    .detach();
    let answer = JsFuture::from(page_can_push());
    cx.spawn(async move |cx| {
        let can_push = answer.await.is_ok_and(|can| can.as_bool() == Some(true));
        cx.update(|cx| {
            cx.global_mut::<Browser>().can_push = can_push;
            cx.refresh_windows();
        });
    })
    .detach();
}

/// Shows `notification`, replacing the one with the same tag.
pub(crate) fn show(notification: &SystemNotification, _cx: &App) {
    page_alert(&notification.tag, &notification.title, &notification.body);
}

/// Takes back the notification with `tag`, if it is still up.
pub(crate) fn withdraw(tag: &str, _cx: &App) {
    page_unalert(tag);
}

/// The number of the window title, on the icon of the installed web app.
pub(crate) fn badge(cx: &mut App) {
    let unread = AppState::global(cx).read(cx).unread_total();
    let number = crate::phone_alerts_model::badge(prefs::get(cx), unread);
    if cx.default_global::<Browser>().badge != Some(number) {
        cx.global_mut::<Browser>().badge = Some(number);
        page_badge(number as f64);
    }
}

/// What the browser allows now. The user can change it at any time in the settings of the site.
pub(crate) fn access() -> Access {
    Access::from_page(&page_access())
}

/// Asks whether the page may show notifications. Call from a click: browsers refuse otherwise.
pub(crate) fn ask(cx: &mut App) {
    let asked = JsFuture::from(page_ask());
    cx.spawn(async move |cx| {
        if asked.await.is_err() {
            tracing::warn!("could not ask for notifications");
        }
        cx.update(|cx| cx.refresh_windows());
    })
    .detach();
}

fn account_id(cx: &App) -> String {
    AppState::global(cx).read(cx).core().account_id()
}

/// What the settings offer for the account on screen.
pub(crate) fn offer(cx: &App) -> Option<Offer> {
    let can_push = cx.try_global::<Browser>().is_some_and(|b| b.can_push);
    let push = can_push.then(|| page_push_on(&account_id(cx)));
    model::offer(access(), push)
}

/// Whether the push switch is being changed.
pub(crate) fn switching(cx: &App) -> bool {
    cx.try_global::<Browser>().is_some_and(|b| b.busy)
}

/// What the settings say after the switch could not be changed.
pub(crate) fn failure(cx: &App) -> Option<&'static str> {
    cx.try_global::<Browser>()
        .is_some_and(|b| b.failed)
        .then(|| {
            diddy_i18n::t!(
                "Check your notification permissions and the server’s Web Push configuration."
            )
        })
}

/// Turns the notifications of the account on screen while Diddy is closed on or off. Call from a
/// click, for the same reason as [`ask`].
pub(crate) fn set_push(on: bool, cx: &mut App) {
    let browser = cx.default_global::<Browser>();
    if browser.busy {
        return;
    }
    browser.busy = true;
    browser.failed = false;
    // The account on screen now, also when another one is chosen before the push service answers.
    let core = AppState::global(cx).read(cx).core().clone();
    let account = core.account_id();
    let register = Closure::<Register>::new(move |key: String, url: String, to: String| {
        let job = core.browser_push(key, url, to);
        future_to_promise(async move {
            job.await
                .map_err(|error| JsValue::from_str(&format!("{error:#}")))?;
            Ok(JsValue::UNDEFINED)
        })
    });
    let changed = JsFuture::from(page_set_push(&account, on, &register));
    cx.refresh_windows();
    cx.spawn(async move |cx| {
        let changed = changed.await;
        // Called by the page until here.
        drop(register);
        cx.update(|cx| {
            let browser = cx.global_mut::<Browser>();
            browser.busy = false;
            browser.failed = changed.is_err();
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The account `account_id` is signed out or deleted here: nothing is pushed for it any more.
pub(crate) fn forget_push(account_id: &str) {
    page_forget_push(account_id);
}
