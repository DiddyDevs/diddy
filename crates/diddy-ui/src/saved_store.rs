//! The saved messages of the signed-in account, shared by the message menu
//! ("Save message" / "Remove from saved") and the Saved page of the inbox.
//! Loaded on first use and again whenever the Saved page opens, so changes
//! from other devices show up there.

use diddy_core::SavedMessage;
use diddy_core::saved_messages::SaveError;
use gpui::{App, AppContext as _, Context, Entity, Global};

use crate::message_model::Available;
use crate::state::AppState;

struct GlobalSavedStore(Entity<SavedStore>);

impl Global for GlobalSavedStore {}

#[derive(Default)]
pub struct SavedStore {
    /// [`AppState::core_generation`] the list belongs to.
    generation: u64,
    list: Option<Vec<SavedMessage>>,
    loading: bool,
    error: Option<String>,
    /// Bumped with every request, so an answer that a newer one overtook is
    /// dropped.
    requests: u64,
}

/// The store, created on first use.
pub fn store(cx: &mut App) -> Entity<SavedStore> {
    if let Some(global) = cx.try_global::<GlobalSavedStore>() {
        return global.0.clone();
    }
    let store = cx.new(|_| SavedStore::default());
    cx.set_global(GlobalSavedStore(store.clone()));
    store
}

impl SavedStore {
    /// Forgets the list of another account.
    fn follow_account(&mut self, cx: &App) {
        let generation = AppState::global(cx).read(cx).core_generation();
        if generation != self.generation {
            *self = Self {
                generation,
                ..Self::default()
            };
        }
    }

    /// Newest first; `None` until loaded.
    pub fn list(&self) -> Option<&[SavedMessage]> {
        self.list.as_deref()
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Why the last load failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_saved(&self, room_id: &str, event_id: &str) -> bool {
        self.list.as_ref().is_some_and(|list| {
            list.iter()
                .any(|item| item.room_id == room_id && item.event_id == event_id)
        })
    }

    /// Loads the list unless it is there or on its way.
    pub fn ensure_loaded(&mut self, cx: &mut Context<Self>) {
        self.follow_account(cx);
        if self.list.is_none() && !self.loading {
            self.reload(cx);
        }
    }

    /// Asks the server for the list again.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.follow_account(cx);
        self.loading = true;
        self.requests += 1;
        let request = self.requests;
        let generation = self.generation;
        let load = AppState::global(cx).read(cx).core().saved_messages();
        cx.spawn(async move |this, cx| {
            let result = load.await;
            this.update(cx, |this, cx| {
                if this.generation != generation || this.requests != request {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(list) => {
                        this.list = Some(list);
                        this.error = None;
                    }
                    Err(err) => this.error = Some(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Saves the message, or removes it if it is saved. Shows the change at
    /// once and reloads afterwards; on failure the message comes back with
    /// the text to show.
    pub fn toggle(
        &mut self,
        room_id: String,
        event_id: String,
        on_error: impl FnOnce(String, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.follow_account(cx);
        let saved = self.is_saved(&room_id, &event_id);
        let core = AppState::global(cx).read(cx).core().clone();
        let request = if saved {
            if let Some(list) = self.list.as_mut() {
                list.retain(|item| !(item.room_id == room_id && item.event_id == event_id));
            }
            core.unsave_message(room_id, event_id)
        } else {
            let saved_ts_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_millis() as u64);
            self.list.get_or_insert_with(Vec::new).insert(
                0,
                SavedMessage {
                    room_id: room_id.clone(),
                    event_id: event_id.clone(),
                    saved_ts_ms,
                },
            );
            core.save_message(room_id, event_id)
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if let Err(err) = result {
                    let text = save_error_text(saved, &err);
                    on_error(text, cx);
                }
                this.reload(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// What to tell the user when saving or removing failed: a full list is said
/// as such, anything else gets the previous client's sentence.
fn save_error_text(was_saved: bool, error: &anyhow::Error) -> String {
    if was_saved {
        diddy_i18n::text(crate::inbox_model::SAVED_REMOVE_FAILED).to_owned()
    } else if matches!(error.downcast_ref(), Some(SaveError::Full)) {
        diddy_i18n::t!(
            "You can save up to {{limit}} messages. Remove some from Inbox > Saved first.",
            limit = diddy_core::saved_messages::SAVED_MESSAGES_LIMIT
        )
    } else {
        diddy_i18n::t!("Could not save this message. Please try again.").to_owned()
    }
}

/// Fills in whether the message of a menu is saved, from what is loaded.
pub fn fill_in(available: &mut Available, room_id: &str, event_id: Option<&str>, cx: &App) {
    if let (Some(saved), Some(event_id)) = (available.save.as_mut(), event_id) {
        *saved = cx
            .try_global::<GlobalSavedStore>()
            .is_some_and(|store| store.0.read(cx).is_saved(room_id, event_id));
    }
}

/// Loads the list for a menu that is about to open.
pub fn prepare(cx: &mut App) {
    store(cx).update(cx, |store, cx| store.ensure_loaded(cx));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_use_the_previous_wording() {
        let offline = anyhow::anyhow!("offline");
        assert_eq!(
            save_error_text(true, &offline),
            "Could not remove this bookmark. Please try again."
        );
        assert_eq!(
            save_error_text(false, &offline),
            "Could not save this message. Please try again."
        );
        // Recognised by its type, also below a context.
        let full = anyhow::Error::new(SaveError::Full).context("saving");
        assert_eq!(
            save_error_text(false, &full),
            "You can save up to 300 messages. Remove some from Inbox > Saved first."
        );
    }
}
