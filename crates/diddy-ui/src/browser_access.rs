//! Native HTML controls for keyboard and assistive technology users. Only
//! expose the active account and the timeline the canvas actually displays.
use diddy_core::{EventContent, ItemKind, LoginRequest, SessionState, TimelineItem};
use gpui::App;
use serde_json::json;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::future_to_promise;
use web_sys::js_sys::Promise;

use crate::timeline_model::TimelineIndex;
use crate::{AppState, views};

type Action = dyn Fn(String, String, String, String) -> Promise;

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name=diddyAccess)]
    fn install(handler: &Closure<Action>, server: &str);
    #[wasm_bindgen(js_name=diddyAccount)]
    fn account(data: &str);
    #[wasm_bindgen(js_name=diddyTranscript)]
    fn transcript(room: &str, data: &str);
    #[wasm_bindgen(js_name=diddyReading)]
    fn reading() -> bool;
}

pub fn init(cx: &mut App) {
    let state = AppState::global(cx);
    let app = cx.to_async();
    let handler = Closure::<Action>::new(move |action: String, a: String, b: String, c: String| {
        let app = app.clone();
        future_to_promise(async move {
            let job = app.update(|cx| {
                let state = AppState::global(cx);
                let current = state.read(cx);
                let logged_in = current.own_user_id().is_some() && !current.session_expired;
                match action.as_str() {
                    "refresh" => {
                        refresh(cx);
                        cx.refresh_windows();
                    }
                    "login" if matches!(current.session, SessionState::LoggedOut) => {
                        return Ok(Some(current.core().login(LoginRequest {
                            homeserver: a,
                            username: b,
                            password: c,
                        })));
                    }
                    "room" if logged_in && current.rooms.iter().any(|r| r.id == a) => {
                        state.update(cx, |state, cx| state.reveal_room(a, cx));
                    }
                    "send"
                        if logged_in
                            && current.selected_room.as_ref() == Some(&a)
                            && !b.trim().is_empty() =>
                    {
                        return Ok(Some(current.core().send_text(a, b)));
                    }
                    "mic" if logged_in => views::press_microphone(&state, cx),
                    "sound" if logged_in => views::press_sound(&state, cx),
                    "push" if logged_in => return Ok(Some(current.core().browser_push(a, b, c))),
                    _ => return Err(JsValue::from_str("The action is no longer available.")),
                }
                Ok(None)
            })?;
            if let Some(job) = job {
                job.await.map_err(|_| {
                    JsValue::from_str("The action failed. Check your connection and try again.")
                })?;
            }
            Ok(JsValue::UNDEFINED)
        })
    });
    install(
        &handler,
        cx.try_global::<crate::DefaultHomeserver>()
            .map_or("", |v| v.0.as_str()),
    );
    handler.forget();
    crate::state::on_unread(&state, cx, |cx| refresh(cx));
    refresh(cx);
}

fn refresh(cx: &App) {
    let entity = AppState::global(cx);
    let state = entity.read(cx);
    let Some(user) = state.own_user_id().filter(|_| !state.session_expired) else {
        account(if matches!(state.session, SessionState::LoggedOut) {
            "null"
        } else {
            "false"
        });
        return;
    };
    let audio = state.calls.shown_audio().map(|a| [a.muted, a.deafened]);
    let rooms: Vec<_> = if reading() {
        state
            .rooms
            .iter()
            .map(|r| (&r.id, &r.name, r.unread_notifications))
            .collect()
    } else {
        vec![]
    };
    account(
        &json!({
            "user": user,
            "account": state.core().account_id(),
            "room": state.selected_room,
            "rooms": rooms,
            "audio": audio,
        })
        .to_string(),
    );
}

pub fn messages(
    room: &str,
    items: &[TimelineItem],
    index: &TimelineIndex,
    shown: impl Fn(usize) -> bool,
) {
    if !reading() {
        return;
    }
    let mut lines: Vec<_> = items
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(i, item)| {
            let ItemKind::Event(event) = &item.kind else {
                return None;
            };
            if !shown(i) {
                return None;
            }
            let text = match &event.content {
                EventContent::Message {
                    body,
                    formatted_html,
                    ..
                } => diddy_core::quote_text(body, formatted_html.as_deref()),
                EventContent::Media(media) => media.filename.clone(),
                EventContent::UnableToDecrypt { .. } => "Unable to decrypt".into(),
                EventContent::Redacted { .. } => "Message deleted".into(),
                _ => return None,
            };
            let warning = if index.warning_at(items, i).is_some() {
                "Unverified. "
            } else {
                ""
            };
            Some((
                &item.id,
                format!(
                    "{warning}{} ({}): {text}",
                    event.sender.name, event.sender.id
                ),
            ))
        })
        .take(50)
        .collect();
    lines.reverse();
    transcript(room, &json!(lines).to_string());
}
