//! One clicked chat video. A fresh paint must account for the entire native
//! surface on every workspace frame, including after scrolling or room changes.
use crate::{plugin_page_model::webview_rect, settings, state::AppState};
use diddy_core::link_preview::{self, Consent};
use gpui::{App, Bounds, Global, Pixels, Window};

#[cfg_attr(target_family = "wasm", path = "chat_player/browser.rs")]
#[cfg_attr(not(target_family = "wasm"), path = "chat_player/native.rs")]
mod platform;

#[derive(Clone)]
pub struct Ticket {
    key: String,
    room: String,
    link: String,
    url: String,
    consent: Consent,
}

fn allowed(consent: &Consent, link: &str, same_room: bool, room_enabled: bool) -> bool {
    same_room && room_enabled && consent.permits(link)
}

impl Ticket {
    pub fn new(key: &str, link: &str, cx: &App) -> Option<Self> {
        let url = link_preview::player_url(link)?;
        let room = AppState::global(cx).read(cx).selected_room()?.id.clone();
        let store = settings::store(cx).read(cx);
        let consent = Consent::new(store.settings().embeds, &store.preview_consent);
        let ticket = Self {
            key: key.into(),
            link: link.into(),
            room,
            url,
            consent,
        };
        ticket.valid(cx).then_some(ticket)
    }
    fn valid(&self, cx: &App) -> bool {
        let Some(room) = AppState::global(cx).read(cx).selected_room() else {
            return false;
        };
        let s = settings::store(cx).read(cx).settings();
        allowed(
            &self.consent,
            &self.link,
            room.id == self.room,
            link_preview::previews_enabled(
                room.is_encrypted,
                s.url_preview,
                s.url_preview_encrypted,
            ),
        )
    }
    pub fn selected(&self, cx: &App) -> bool {
        cx.try_global::<Player>().is_some_and(|p| {
            p.ticket.key == self.key && p.ticket.url == self.url && p.ticket.room == self.room
        })
    }
    pub fn failed(&self, cx: &App) -> bool {
        self.selected(cx) && cx.global::<Player>().failed
    }
    pub fn toggle(self, cx: &mut App) {
        if !self.valid(cx) {
            return;
        }
        let close = self.selected(cx) && !self.failed(cx);
        stop(cx);
        if !close {
            cx.set_global(Player {
                ticket: self,
                surface: None,
                painted: false,
                failed: false,
                #[cfg(target_os = "linux")]
                pump: None,
            });
        }
        cx.refresh_windows();
    }
    pub fn paint(&self, b: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        if !self.selected(cx) || !self.valid(cx) || b.intersect(&window.content_mask().bounds) != b
        {
            return;
        }
        let Some(rect) = webview_rect(
            b.origin.x.into(),
            b.origin.y.into(),
            b.size.width.into(),
            b.size.height.into(),
        ) else {
            return;
        };
        let p = cx.global_mut::<Player>();
        p.painted = true;
        if p.failed {
            return;
        }
        let result = match &mut p.surface {
            Some(surface) => surface.place(rect),
            None => platform::Surface::new(&self.url, window, rect)
                .map(|surface| p.surface = Some(surface)),
        };
        if let Err(error) = result {
            tracing::warn!(%error,"Chat player unavailable");
            p.surface = None;
            p.failed = true;
            window.refresh();
        }
        #[cfg(target_os = "linux")]
        if !p.failed && p.pump.is_none() {
            let task = cx.spawn(async move |cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(16))
                        .await;
                    for _ in 0..32 {
                        if !gtk::events_pending() {
                            break;
                        }
                        gtk::main_iteration_do(false);
                    }
                }
            });
            cx.global_mut::<Player>().pump = Some(task);
        }
    }
}

struct Player {
    ticket: Ticket,
    surface: Option<platform::Surface>,
    painted: bool,
    failed: bool,
    #[cfg(target_os = "linux")]
    pump: Option<gpui::Task<()>>,
}
impl Global for Player {}

pub fn stop(cx: &mut App) {
    if cx.has_global::<Player>() {
        cx.remove_global::<Player>();
    }
}

pub fn end_frame(covered: bool, cx: &mut App) {
    if let Some(p) = cx.try_global::<Player>() {
        if covered || (!p.painted && !p.failed) || !p.ticket.valid(cx) {
            stop(cx);
            cx.refresh_windows();
        } else {
            cx.global_mut::<Player>().painted = false;
        }
    }
}

#[cfg(test)]
mod spec;
