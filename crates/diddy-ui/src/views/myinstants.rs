//! "Import from MyInstants": search the site or paste a link, hear the
//! results and add the chosen ones to the soundboard, as the previous
//! client's dialog (`features/call/MyInstantsImport.tsx`). Opened from both
//! soundboards; `DiddyRoot` shows it above everything else.

use std::collections::HashSet;
use std::time::Duration;

use anyhow::Result;
use diddy_audio::{Added, TrackHandle, prepare_download};
use diddy_core::Core;
use diddy_core::myinstants::{Sound, Target, add_page, parse_input, sound_extension};
use gpui::prelude::*;
use gpui::{
    AsyncApp, Context, Entity, EventEmitter, FocusHandle, Focusable, KeyDownEvent, ScrollHandle,
    SharedString, Window, actions, div, px,
};

use crate::audio::{self, Audio, Soundboard};
use crate::components::{
    Button, InputEvent, Modal, Spinner, TextInput, focus, h_flex, icon, v_flex,
};
use crate::icons::Icon;
use crate::load_more_model::{Paging, remaining_below, should_load_more};
use crate::myinstants_model::{self as model, Tally};
use crate::native::FieldKind;
use crate::soundboard_sync;
use crate::state::AppState;
use crate::theme::{ActiveTheme as _, font_size, fs, radius};

actions!(diddy, [OpenMyInstantsImport]);

/// Pause between two requests, to be gentle with MyInstants.
const PAUSE: Duration = Duration::from_millis(150);
/// How often a preview is checked for having ended.
const PREVIEW_TICK: Duration = Duration::from_millis(200);

pub enum MyInstantsEvent {
    Close,
}

/// The sound being heard.
struct Preview {
    path: String,
    /// `None` while it is downloading.
    handle: Option<TrackHandle>,
}

pub struct MyInstantsImport {
    input: Entity<TextInput>,
    focus: FocusHandle,
    results: Vec<Sound>,
    /// Paths of the ticked results.
    selected: HashSet<String>,
    /// The search the results came from; `None` for a single sound.
    term: Option<String>,
    /// The page that loads next, as the end of the results comes near.
    next_page: Option<u32>,
    /// Loading `next_page` failed; it waits for "Retry".
    more_failed: bool,
    /// How far the results are scrolled.
    scroll: ScrollHandle,
    /// One focus handle per result, and the row that had the keyboard.
    row_focus: Vec<FocusHandle>,
    focused_row: Option<usize>,
    busy: bool,
    /// "Stop" was pressed.
    stop: bool,
    status: Option<SharedString>,
    error: Option<SharedString>,
    preview: Option<Preview>,
}

impl EventEmitter<MyInstantsEvent> for MyInstantsImport {}

impl Focusable for MyInstantsImport {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

impl MyInstantsImport {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            TextInput::new(window, cx)
                .kind(FieldKind::Address)
                .placeholder(diddy_i18n::text(model::PLACEHOLDER))
        });
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { .. } => this.search(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        input.focus_handle(cx).focus(window, cx);
        // However the dialog goes away, the preview goes with it.
        cx.on_release(|this, _| this.stop_preview()).detach();
        Self {
            input,
            focus: cx.focus_handle(),
            results: Vec::new(),
            selected: HashSet::new(),
            term: None,
            next_page: None,
            more_failed: false,
            scroll: ScrollHandle::new(),
            row_focus: Vec::new(),
            focused_row: None,
            busy: false,
            stop: false,
            status: None,
            error: None,
            preview: None,
        }
    }

    fn core(cx: &gpui::App) -> Core {
        AppState::global(cx).read(cx).core().clone()
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.stop = true;
        self.stop_preview();
        cx.emit(MyInstantsEvent::Close);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let target = parse_input(self.input.read(cx).value());
        self.stop_preview();
        self.results.clear();
        self.selected.clear();
        self.term = None;
        self.next_page = None;
        self.more_failed = false;
        self.status = None;
        self.error = None;
        cx.notify();
        match target {
            None => self.error = Some(diddy_i18n::text(model::NO_INPUT).into()),
            Some(Target::Instant { url }) => {
                let request = Self::core(cx).myinstants_instant(url);
                self.run(cx, async move |this, cx| {
                    let sound = request.await?;
                    this.update(cx, |this, _| {
                        // The one sound of a link is what is wanted.
                        this.selected.insert(sound.path.clone());
                        this.results = vec![sound];
                    })
                });
            }
            Some(Target::Search { term, page }) => {
                self.term = Some(term.clone());
                let request = Self::core(cx).myinstants_search(term, page);
                self.run(cx, async move |this, cx| {
                    let found = request.await?;
                    this.update(cx, |this, _| {
                        this.next_page = add_page(&mut this.results, found, page);
                        if this.results.is_empty() {
                            this.status = Some(diddy_i18n::text(model::NOTHING_FOUND).into());
                        }
                    })
                });
            }
        }
    }

    fn load_more(&mut self, cx: &mut Context<Self>) {
        let (false, Some(term), Some(page)) = (self.busy, self.term.clone(), self.next_page) else {
            return;
        };
        let request = Self::core(cx).myinstants_search(term, page);
        self.error = None;
        self.run(cx, async move |this, cx| {
            let found = request.await;
            this.update(cx, |this, _| this.more_failed = found.is_err())?;
            let found = found?;
            this.update(cx, |this, _| {
                this.next_page = add_page(&mut this.results, found, page);
            })
        });
    }

    /// Asks for the next page once the end of the results comes near.
    fn load_near_end(&self, window: &mut Window, cx: &mut Context<Self>) {
        let paging = Paging {
            has_more: self.term.is_some() && self.next_page.is_some(),
            loading: self.busy,
            failed: self.more_failed,
        };
        let remaining = remaining_below(
            f32::from(self.scroll.offset().y),
            f32::from(self.scroll.max_offset().y),
        );
        if should_load_more(remaining, paging) {
            cx.defer_in(window, |this, _, cx| this.load_more(cx));
        }
    }

    /// Runs `work` while the dialog is busy and shows why it failed.
    fn run(
        &mut self,
        cx: &mut Context<Self>,
        work: impl AsyncFnOnce(&gpui::WeakEntity<Self>, &mut AsyncApp) -> Result<()> + 'static,
    ) {
        self.busy = true;
        self.stop = false;
        cx.spawn(async move |this, cx| {
            let result = work(&this, cx).await;
            // An error means the dialog is closed.
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                if let Err(error) = result {
                    this.error = Some(format!("{error:#}").into());
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn import_selected(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let sounds = model::selected_sounds(&self.results, &self.selected);
        self.error = None;
        self.run(cx, async move |this, cx| import(this, sounds, cx).await);
    }

    fn import_all(&mut self, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.error = None;
        self.run(cx, async move |this, cx| {
            load_remaining(this, cx).await?;
            let sounds = this.update(cx, |this, _| this.results.clone())?;
            import(this, sounds, cx).await
        });
    }

    fn toggle(&mut self, path: &str, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if !self.selected.remove(path) {
            self.selected.insert(path.to_owned());
        }
        cx.notify();
    }

    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if model::all_selected(&self.results, &self.selected) {
            self.selected.clear();
        } else {
            self.selected = self.results.iter().map(|s| s.path.clone()).collect();
        }
        cx.notify();
    }

    fn stop_preview(&mut self) {
        if let Some(handle) = self.preview.take().and_then(|preview| preview.handle) {
            handle.stop();
        }
    }

    /// Plays a result for us only, or stops it if it is the one playing.
    fn toggle_preview(&mut self, path: String, cx: &mut Context<Self>) {
        let playing = self.preview.as_ref().is_some_and(|p| p.path == path);
        self.stop_preview();
        self.error = None;
        cx.notify();
        if playing {
            return;
        }
        self.preview = Some(Preview {
            path: path.clone(),
            handle: None,
        });
        let request = Self::core(cx).myinstants_download(path.clone());
        cx.spawn(async move |this, cx| {
            let result = match request.await {
                Ok(bytes) => {
                    let extension = sound_extension(&path);
                    cx.background_spawn(async move {
                        prepare_download(bytes, &extension).map(|clip| clip.preview())
                    })
                    .await
                }
                Err(error) => Err(error),
            };
            let handle = this.update(cx, |this, cx| {
                // Stopped, or another sound was asked for meanwhile.
                let preview = this.preview.as_mut().filter(|p| p.path == path)?;
                cx.notify();
                match result {
                    Ok(pcm) => {
                        let handle = cx.global::<Audio>().player.play_preview(pcm);
                        preview.handle = Some(handle.clone());
                        Some(handle)
                    }
                    Err(error) => {
                        this.preview = None;
                        this.error = Some(model::preview_failed(&format!("{error:#}")).into());
                        None
                    }
                }
            });
            let Ok(Some(handle)) = handle else {
                return;
            };
            while !handle.finished() {
                cx.background_executor().timer(PREVIEW_TICK).await;
                // Gone with the dialog.
                if this.upgrade().is_none() {
                    return;
                }
            }
            let _ = this.update(cx, |this, cx| {
                // Another preview stops this one, and has its own handle.
                if this.preview.as_ref().is_some_and(|p| p.path == path) {
                    this.preview = None;
                    if handle.unavailable() {
                        let reason = diddy_i18n::t!("Audio output is not available.");
                        this.error = Some(model::preview_failed(reason).into());
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Keeps the row with the keyboard on screen.
    fn follow_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.row_focus
            .resize_with(self.results.len(), || cx.focus_handle());
        let focused = self
            .row_focus
            .iter()
            .position(|row| row.contains_focused(window, cx));
        if focused != self.focused_row {
            self.focused_row = focused;
            if let Some(row) = focused
                && window.last_input_was_keyboard()
            {
                self.scroll.scroll_to_item(row);
            }
        }
    }

    fn row(&self, index: usize, sound: &Sound, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let selected = self.selected.contains(&sound.path);
        let preview = self.preview.as_ref().filter(|p| p.path == sound.path);
        let playing = preview.is_some();
        let loading = preview.is_some_and(|p| p.handle.is_none());
        let check = div()
            .flex_none()
            .size(px(16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(4.))
            .border_1()
            .border_color(if selected {
                theme.primary
            } else {
                theme.border
            })
            .when(selected, |el| {
                el.bg(theme.primary)
                    .text_color(theme.primary_foreground)
                    .child(icon(Icon::Check, px(12.)))
            });
        let path = sound.path.clone();
        let tip: SharedString = model::preview_label(&sound.name, playing).into();
        let hover = theme.list_hover;
        let listen = div()
            .id(("myinstants-preview", index))
            .flex_none()
            .size(fs(28.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(radius::CONTROL)
            .tooltip(move |_, cx| crate::components::Tooltip::text(tip.clone(), cx))
            .child(if loading {
                Spinner::new().into_any_element()
            } else {
                let glyph = if playing { Icon::Pause } else { Icon::Play };
                icon(glyph, px(14.)).into_any_element()
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                // The row below would tick the sound.
                cx.stop_propagation();
                this.toggle_preview(path.clone(), cx);
            }));
        let listen = focus::control(listen, &theme)
            .cursor_pointer()
            .hover(move |el| el.bg(hover));
        let path = sound.path.clone();
        let ring = focus::ring(&theme);
        h_flex()
            .id(("myinstants-result", index))
            .when_some(self.row_focus.get(index), |el, handle| {
                el.track_focus(&handle.clone().tab_index(0).tab_stop(true))
            })
            .focus_visible(move |el| el.shadow(ring))
            .flex_none()
            .gap(px(8.))
            .px(px(8.))
            .py(px(4.))
            .rounded(radius::CONTROL)
            .when(selected, |el| el.bg(theme.primary.opacity(0.16)))
            .when(!self.busy, |el| el.cursor_pointer())
            .child(check)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(sound.name.clone()),
            )
            .child(listen)
            .on_click(cx.listener(move |this, _, _, cx| this.toggle(&path, cx)))
    }
}

/// Reads the result pages "Import all" has not seen yet.
async fn load_remaining(
    this: &gpui::WeakEntity<MyInstantsImport>,
    cx: &mut AsyncApp,
) -> Result<()> {
    for _ in 0..model::MAX_PAGES_FOR_ALL {
        let next = this.update(cx, |this, cx| {
            let (false, Some(term), Some(page)) = (this.stop, this.term.clone(), this.next_page)
            else {
                return None;
            };
            this.status = Some(model::loading_line(this.results.len()).into());
            cx.notify();
            Some((
                MyInstantsImport::core(cx).myinstants_search(term, page),
                page,
            ))
        })?;
        let Some((request, page)) = next else {
            break;
        };
        let found = request.await?;
        this.update(cx, |this, cx| {
            this.next_page = add_page(&mut this.results, found, page);
            cx.notify();
        })?;
        cx.background_executor().timer(PAUSE).await;
    }
    Ok(())
}

/// Adds `sounds` to the soundboard one after the other until "Stop" or the
/// dialog is closed.
async fn import(
    this: &gpui::WeakEntity<MyInstantsImport>,
    sounds: Vec<Sound>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let mut tally = Tally::default();
    let count = sounds.len();
    for (index, sound) in sounds.into_iter().enumerate() {
        let next = this.update(cx, |this, cx| {
            if this.stop {
                return None;
            }
            this.status = Some(model::importing_line(index + 1, count).into());
            cx.notify();
            let request = MyInstantsImport::core(cx).myinstants_download(sound.path.clone());
            Some((request, cx.global::<Audio>().soundboard.clone()))
        })?;
        let Some((request, library)) = next else {
            break;
        };
        let added = match request.await {
            Ok(bytes) => {
                cx.background_spawn(async move { add(&library, &sound, bytes) })
                    .await
            }
            Err(error) => Err(error),
        };
        match added {
            Ok(added) => match added.changed() {
                Some(clip) => {
                    tally.added += 1;
                    cx.update(|cx| {
                        audio::library_changed(cx);
                        if let Some(path) = &clip.myinstants {
                            soundboard_sync::sound_added(path, &clip.name, cx);
                        }
                    });
                }
                None => tally.existing += 1,
            },
            Err(error) => {
                tracing::warn!("could not import a sound from MyInstants: {error:#}");
                tally.failed += 1;
            }
        }
        cx.background_executor().timer(PAUSE).await;
    }
    this.update(cx, |this, cx| {
        this.status = Some(tally.summary(this.stop).into());
        cx.notify();
    })
}

/// Cuts a downloaded sound to length and stores it.
fn add(library: &Soundboard, sound: &Sound, bytes: Vec<u8>) -> Result<Added> {
    let clip = prepare_download(bytes, &sound_extension(&sound.path))?;
    library.add_download(&sound.name, &sound.path, clip)
}

impl Render for MyInstantsImport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.results.is_empty() {
            self.load_near_end(window, cx);
        }
        let theme = cx.theme().clone();
        self.follow_focus(window, cx);
        let can_search = !self.busy && !self.input.read(cx).value().trim().is_empty();
        let search = h_flex()
            .gap(px(8.))
            .child(div().flex_1().min_w_0().child(self.input.clone()))
            .child(
                Button::new("myinstants-search", diddy_i18n::t!("Search"))
                    // Importing is the main action once there is something
                    // to import.
                    .map(|button| {
                        if self.results.is_empty() {
                            button.primary()
                        } else {
                            button.secondary()
                        }
                    })
                    .loading(self.busy)
                    .disabled(!can_search)
                    .on_click(cx.listener(|this, _, _, cx| this.search(cx))),
            );

        let more = self.next_page.is_some();
        let selected = self.selected.len();
        let results = (!self.results.is_empty()).then(|| {
            let select = Button::new(
                "myinstants-select-all",
                if model::all_selected(&self.results, &self.selected) {
                    diddy_i18n::t!("Select none")
                } else {
                    diddy_i18n::t!("Select all")
                },
            )
            .secondary()
            .disabled(self.busy)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_all(cx)));
            let rows: Vec<_> = self
                .results
                .iter()
                .enumerate()
                .map(|(index, sound)| self.row(index, sound, cx).into_any_element())
                .collect();
            let actions = h_flex()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    Button::new(
                        "myinstants-import-selected",
                        model::import_selected_label(selected),
                    )
                    .primary()
                    .disabled(self.busy || selected == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.import_selected(cx))),
                )
                .child(
                    Button::new(
                        "myinstants-import-all",
                        model::import_all_label(self.results.len(), more),
                    )
                    .soft()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.import_all(cx))),
                )
                .when(more && self.more_failed, |el| {
                    el.child(
                        Button::new("myinstants-retry-more", diddy_i18n::t!("Retry"))
                            .secondary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| this.load_more(cx))),
                    )
                })
                .when(self.busy, |el| {
                    el.child(
                        Button::new("myinstants-stop", diddy_i18n::t!("Stop"))
                            .danger()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.stop = true;
                                cx.notify();
                            })),
                    )
                });
            v_flex()
                .gap(px(8.))
                .child(
                    h_flex().justify_between().gap(px(8.)).child(select).child(
                        div()
                            .text_size(fs(font_size::CAPTION))
                            .text_color(theme.muted_foreground)
                            .child(model::selection_line(selected, self.results.len(), more)),
                    ),
                )
                .child(
                    div()
                        .id("myinstants-results")
                        .max_h(px(300.))
                        .overflow_y_scroll()
                        .track_scroll(&self.scroll)
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(rows)
                        // More results load as the end comes near.
                        .when(more && !self.more_failed, |el| {
                            el.child(h_flex().justify_center().py(px(8.)).child(Spinner::new()))
                        }),
                )
                .child(actions)
        });

        let modal = Modal::new("myinstants-import", diddy_i18n::text(model::TITLE))
            .width(px(460.))
            .on_close(cx.listener(|this, _, _, cx| this.close(cx)))
            .child(search)
            .children(results)
            .children(self.status.clone().map(|status| div().child(status)))
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_color(theme.danger).child(error)),
            )
            .child(
                div()
                    .text_size(fs(font_size::CAPTION))
                    .text_color(theme.muted_foreground)
                    .child(model::NOTE),
            );
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close(cx);
                }
            }))
            .child(modal)
    }
}
