//! What is asked of the page itself: storage, the tab's lock, the server's
//! `config.json` and the databases of signed-out sessions.
//!
//! Newer or less common browser interfaces go through `Reflect`: `web_sys`
//! only has them behind its unstable switch.

use std::time::Duration;

use js_sys::{Array, Function, Object, Promise, Reflect};
use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use wasm_bindgen_futures::JsFuture;

use crate::rules::session::{self, Saved};
use crate::rules::time::Civil;

/// Set when the server ended the session, for the page that loads next.
const ENDED_KEY: &str = "diddy.session-ended";
/// The lock one tab holds while it uses the session's stores.
const LOCK_NAME: &str = "diddy";

fn window() -> Option<web_sys::Window> {
    web_sys::window()
}

fn get(target: &JsValue, name: &str) -> Option<JsValue> {
    Reflect::get(target, &name.into())
        .ok()
        .filter(|value| !value.is_undefined() && !value.is_null())
}

fn call(target: &JsValue, name: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let method: Function = Reflect::get(target, &name.into())?.dyn_into()?;
    method.apply(target, &args.iter().cloned().collect::<Array>())
}

fn storage() -> Option<web_sys::Storage> {
    window()?.local_storage().ok().flatten()
}

fn read(key: &str) -> Option<String> {
    storage()?.get_item(key).ok().flatten()
}

/// Whether it was kept: storage may be full or switched off.
fn write(key: &str, value: &str) -> bool {
    storage().is_some_and(|storage| storage.set_item(key, value).is_ok())
}

fn remove(key: &str) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(key);
    }
}

pub fn saved_session() -> Option<Saved> {
    Saved::decode(&read(session::SESSION_KEY)?)
}

pub fn save_session(saved: &Saved) -> bool {
    saved
        .encode()
        .is_some_and(|text| write(session::SESSION_KEY, &text))
}

pub fn forget_session() {
    remove(session::SESSION_KEY);
}

/// The session ended without the user asking for it.
pub fn note_ended() {
    write(ENDED_KEY, "1");
}

pub fn take_ended() -> bool {
    let ended = read(ENDED_KEY).is_some();
    remove(ENDED_KEY);
    ended
}

fn trash() -> Vec<String> {
    session::decode_trash(read(session::TRASH_KEY).as_deref())
}

fn write_trash(stores: &[String]) {
    if stores.is_empty() {
        remove(session::TRASH_KEY);
    } else if let Ok(text) = serde_json::to_string(stores) {
        write(session::TRASH_KEY, &text);
    }
}

/// Marks a store to be deleted: now, or by the next page that loads.
pub fn discard_store(store: &str) {
    write_trash(&session::add_trash(trash(), store));
}

/// Takes a store back from the ones to delete, as a sign-in that worked does.
pub fn keep_store(store: &str) {
    let mut stores = trash();
    stores.retain(|other| other != store);
    write_trash(&stores);
}

/// Deletes the databases of the discarded stores. One that is still open
/// stays listed and is tried again by the next page.
pub async fn empty_trash() {
    for store in trash() {
        // Never the session in use.
        let in_use = saved_session().is_some_and(|saved| saved.store == store);
        if in_use || delete_databases(&store).await {
            keep_store(&store);
        }
    }
}

async fn delete_databases(store: &str) -> bool {
    let Some(factory) = window().and_then(|window| get(&window, "indexedDB")) else {
        return false;
    };
    // Ask which databases there are; older browsers cannot say, and then the
    // names the SDK uses are tried.
    let listed = match call(&factory, "databases", &[])
        .ok()
        .and_then(|promise| promise.dyn_into::<Promise>().ok())
    {
        Some(promise) => JsFuture::from(promise).await.ok(),
        None => None,
    };
    let names: Vec<String> = match listed {
        Some(listed) => Array::from(&listed)
            .iter()
            .filter_map(|database| get(&database, "name")?.as_string())
            .filter(|name| session::belongs_to(name, store))
            .collect(),
        None => session::databases(store),
    };
    let mut all = true;
    for name in names {
        all &= delete_database(&factory, &name).await;
    }
    all
}

/// Whether the database is gone.
async fn delete_database(factory: &JsValue, name: &str) -> bool {
    let Ok(request) = call(factory, "deleteDatabase", &[name.into()]) else {
        return false;
    };
    let done = Promise::new(&mut |resolve, _| {
        let settle = |event: &str, gone: bool| {
            let resolve = resolve.clone();
            let handler = Closure::once_into_js(move || {
                let _ = resolve.call1(&JsValue::NULL, &gone.into());
            });
            let _ = Reflect::set(&request, &event.into(), &handler);
        };
        settle("onsuccess", true);
        settle("onerror", false);
        // Still open somewhere: it goes once that closes, but do not wait.
        settle("onblocked", false);
    });
    JsFuture::from(done)
        .await
        .is_ok_and(|gone| gone.as_bool() == Some(true))
}

/// Holds the tab's lock until the page is left. `false`: another tab has it.
/// Without the Web Locks interface (a page not served over HTTPS) nothing can
/// be told, and the tab goes on.
pub async fn lock() -> bool {
    let Some(locks) = window().and_then(|window| get(&window.navigator(), "locks")) else {
        return true;
    };
    let answer = Promise::new(&mut |resolve, _| {
        let granted = resolve.clone();
        let callback = Closure::once_into_js(move |lock: JsValue| -> Promise {
            let held = !lock.is_null();
            let _ = granted.call1(&JsValue::NULL, &held.into());
            if held {
                // A promise that never settles keeps the lock.
                Promise::new(&mut |_, _| {})
            } else {
                Promise::resolve(&JsValue::UNDEFINED)
            }
        });
        let options = Object::new();
        let _ = Reflect::set(&options, &"ifAvailable".into(), &true.into());
        if call(
            &locks,
            "request",
            &[LOCK_NAME.into(), options.into(), callback],
        )
        .is_err()
        {
            let _ = resolve.call1(&JsValue::NULL, &true.into());
        }
    });
    JsFuture::from(answer)
        .await
        .map_or(true, |held| held.as_bool() != Some(false))
}

/// The text of a file next to the page; `None` if there is none.
pub async fn fetch_text(path: &str) -> Option<String> {
    let response = JsFuture::from(window()?.fetch_with_str(path)).await.ok()?;
    let response: web_sys::Response = response.dyn_into().ok()?;
    if !response.ok() {
        return None;
    }
    JsFuture::from(response.text().ok()?)
        .await
        .ok()?
        .as_string()
}

/// Random bytes from the browser's generator.
pub fn random<const N: usize>() -> Option<[u8; N]> {
    let mut bytes = [0; N];
    window()?
        .crypto()
        .ok()?
        .get_random_values_with_u8_array(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// Loads the page anew, which frees everything the session held.
pub fn reload() {
    if let Some(window) = window() {
        let _ = window.location().reload();
    }
}

/// Whether the keys follow macOS, where Cmd does what Ctrl does elsewhere.
pub fn is_mac() -> bool {
    window()
        .and_then(|window| window.navigator().user_agent().ok())
        .is_some_and(|agent| agent.contains("Mac"))
}

/// The browser's local date and time of a Unix timestamp.
pub fn local_time(at_ms: u64) -> Civil {
    civil(&js_sys::Date::new(&JsValue::from_f64(at_ms as f64)))
}

pub fn now() -> Civil {
    civil(&js_sys::Date::new_0())
}

fn civil(date: &js_sys::Date) -> Civil {
    Civil {
        year: i32::try_from(date.get_full_year()).unwrap_or(1970),
        month: date.get_month() + 1,
        day: date.get_date(),
        hour: date.get_hours(),
        minute: date.get_minutes(),
    }
}

/// Resolves after `duration`, for waits outside of GPUI's executor.
pub async fn sleep(duration: Duration) {
    let millis = i32::try_from(duration.as_millis()).unwrap_or(i32::MAX);
    let done = Promise::new(&mut |resolve, _| {
        let started = window().is_some_and(|window| {
            window
                .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, millis)
                .is_ok()
        });
        if !started {
            let _ = resolve.call0(&JsValue::NULL);
        }
    });
    let _ = JsFuture::from(done).await;
}
