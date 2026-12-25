use std::ops::Range;

use diddy_core::{
    MediaContent, RoomMediaItem, RoomMediaKind, format_size, media_of_kind, merge_media,
};
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, ImageSource, ObjectFit, ScrollHandle, SharedString,
    Window, div, hsla, px,
};

use super::RoomSettingsDialog;
use crate::components::{IconButton, SegmentedControl, Spinner, focus, h_flex, icon, v_flex};
use crate::icons::Icon;
use crate::load_more_model::{Paging, remaining_below, should_load_more};
use crate::media_cache::{self, SaveState};
use crate::theme::{ActiveTheme as _, img, radius};
use crate::timeline_model::local_date_label;
use crate::views::image_viewer::{ImageViewer, ViewerEvent};
use crate::views::settings::kit::{self, Tone, button, fs};

/// Side of a square tile, and the space between tiles.
const TILE: f32 = 120.;
const GAP: f32 = 8.;
const ROW: f32 = TILE + GAP;
/// What lies above the grid in the scrolled page: its padding and the chips.
const ABOVE_GRID: f32 = 84.;
/// What the page keeps free beside its column.
const BESIDE_COLUMN: f32 = 80.;
/// Rows above and below the visible ones whose thumbnails are loaded too.
const MARGIN: usize = 3;

/// What the page keeps between renders.
pub(super) struct MediaState {
    kind: RoomMediaKind,
    /// Everything found so far, of every kind, newest first.
    items: Vec<RoomMediaItem>,
    /// Where the next older page starts.
    next: Option<String>,
    /// Whether a page has arrived yet.
    started: bool,
    loading: bool,
    /// Whether the last request failed.
    failed: bool,
    /// How far the page is scrolled, which decides the thumbnails to load.
    pub(super) scroll: ScrollHandle,
    /// A picture opened over the sheet.
    pub(super) viewer: Option<Entity<ImageViewer>>,
    /// Whether the last frame had it.
    pub(super) viewing: bool,
}

impl Default for MediaState {
    fn default() -> Self {
        Self {
            kind: RoomMediaKind::Pictures,
            items: Vec::new(),
            next: None,
            started: false,
            loading: false,
            failed: false,
            scroll: ScrollHandle::new(),
            viewer: None,
            viewing: false,
        }
    }
}

impl RoomSettingsDialog {
    /// Loads the first page when the page is opened for the first time.
    pub(super) fn open_media_page(&mut self, cx: &mut Context<Self>) {
        if !self.media.started {
            self.load_media(cx);
        }
    }

    /// Loads the next older page; the newest one if there is none yet.
    fn load_media(&mut self, cx: &mut Context<Self>) {
        if self.media.loading {
            return;
        }
        self.media.loading = true;
        self.media.failed = false;
        let request = self.state.read(cx).core().room_media(
            self.room_id.clone(),
            None,
            self.media.next.clone(),
        );
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let media = &mut this.media;
                media.loading = false;
                match result {
                    Ok(page) => {
                        media.started = true;
                        media.next = page.next;
                        merge_media(&mut media.items, page.items);
                    }
                    Err(err) => {
                        tracing::warn!("listing the room's media failed: {err:#}");
                        media.failed = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Asks for the next older page once the end of the page comes near.
    fn load_media_near_end(&self, cx: &mut Context<Self>) {
        let media = &self.media;
        let paging = Paging {
            has_more: media.started && media.next.is_some(),
            loading: media.loading,
            failed: media.failed,
        };
        let remaining = remaining_below(
            f32::from(media.scroll.offset().y),
            f32::from(media.scroll.max_offset().y),
        );
        if should_load_more(remaining, paging) {
            // Not while rendering: loading notifies the dialog.
            let view = cx.weak_entity();
            cx.defer(move |cx| {
                view.update(cx, |this, cx| this.load_media(cx)).ok();
            });
        }
    }

    fn view_picture(&mut self, media: MediaContent, window: &mut Window, cx: &mut Context<Self>) {
        let viewer = cx.new(|cx| ImageViewer::new(media, window, cx));
        cx.subscribe_in(
            &viewer,
            window,
            |this, _, ViewerEvent::Closed, window, cx| {
                this.media.viewer = None;
                this.focus.focus(window, cx);
                cx.notify();
            },
        )
        .detach();
        self.media.viewer = Some(viewer);
        cx.notify();
    }

    /// Closes the sheet and jumps to the message.
    fn show_in_chat(&mut self, event_id: String, cx: &mut Context<Self>) {
        let room_id = self.room_id.clone();
        self.state
            .update(cx, |state, cx| state.open_event(room_id, event_id, cx));
        self.close(cx);
    }

    pub(super) fn media_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.load_media_near_end(cx);
        let kind = self.media.kind;
        let items = std::mem::take(&mut self.media.items);
        let shown = media_of_kind(&items, kind);

        let labels: Vec<SharedString> = RoomMediaKind::ALL
            .into_iter()
            .map(|other| chip_label(other, media_of_kind(&items, other).len()).into())
            .collect();
        let selected = RoomMediaKind::ALL
            .iter()
            .position(|other| *other == kind)
            .unwrap_or(0);
        let view = cx.weak_entity();
        let chips = h_flex().child(
            SegmentedControl::new("room-media-kind", labels, selected).on_select(
                move |index, _, cx| {
                    view.update(cx, |this, cx| {
                        this.media.kind = RoomMediaKind::ALL[index];
                        cx.notify();
                    })
                    .ok();
                },
            ),
        );

        let content = if kind == RoomMediaKind::Files {
            let rows: Vec<AnyElement> = shown
                .iter()
                .enumerate()
                .map(|(index, item)| self.file_row(index, item, cx))
                .collect();
            v_flex().gap(px(4.)).children(rows).into_any_element()
        } else {
            self.media_grid(&shown, cx)
        };

        let footer = self.media_footer(shown.len(), cx);
        drop(shown);
        self.media.items = items;
        vec![
            v_flex()
                .gap(px(16.))
                .child(chips)
                .child(content)
                .child(footer)
                .into_any_element(),
        ]
    }

    fn media_grid(&self, items: &[&RoomMediaItem], cx: &mut Context<Self>) -> AnyElement {
        let scroll = &self.media.scroll;
        let per_row = columns(f32::from(scroll.bounds().size.width));
        // Only thumbnails near the screen are asked for: a room can have
        // thousands, more than are kept decoded.
        let near = rows_to_load(
            -f32::from(scroll.offset().y),
            f32::from(scroll.bounds().size.height),
        );
        let rows: Vec<_> = items
            .chunks(per_row)
            .enumerate()
            .map(|(row, chunk)| {
                let tiles: Vec<AnyElement> = chunk
                    .iter()
                    .enumerate()
                    .map(|(column, item)| {
                        self.tile(row * per_row + column, item, near.contains(&row), cx)
                    })
                    .collect();
                h_flex()
                    .flex_none()
                    .h(px(TILE))
                    .gap(px(GAP))
                    .children(tiles)
            })
            .collect();
        v_flex().gap(px(GAP)).children(rows).into_any_element()
    }

    fn tile(
        &self,
        index: usize,
        item: &RoomMediaItem,
        load: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let video = item.kind == RoomMediaKind::Videos;
        let spoiler_key = format!("room-media-{}", item.event_id);
        let hidden = item.media.spoiler.is_some() && !media_cache::is_revealed(&spoiler_key, cx);
        let preview = item.media.preview.as_ref().filter(|_| load && !hidden);
        let picture =
            preview.and_then(|preview| media_cache::preview(preview, Some(cx.entity_id()), cx));
        let loading = picture.is_none()
            && preview
                .is_some_and(|preview| !media_cache::failed(&preview.source, preview.format, cx));
        let inside = if hidden {
            div()
                .text_size(fs(12.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(diddy_i18n::t!("Spoiler"))
                .into_any_element()
        } else if let Some(picture) = picture {
            img(ImageSource::from(picture))
                .size_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else if loading {
            Spinner::new().into_any_element()
        } else {
            let glyph = if video {
                Icon::VideoCamera
            } else {
                Icon::Photo
            };
            icon(glyph, px(24.))
                .color(theme.muted_foreground)
                .into_any_element()
        };
        let media = item.media.clone();
        let event_id = item.event_id.clone();
        let tile = div()
            .id(("room-media-tile", index))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(TILE))
            .rounded(radius::SMALL)
            .overflow_hidden()
            .bg(theme.secondary)
            .cursor_pointer();
        focus::control(tile, &theme)
            .hover(|el| el.opacity(0.85))
            .child(inside)
            .when(video, |el| {
                el.child(
                    div()
                        .absolute()
                        .right(px(4.))
                        .bottom(px(4.))
                        .p(px(4.))
                        .rounded_full()
                        .bg(hsla(0., 0., 0., 0.55))
                        .child(icon(Icon::Play, px(14.)).filled(true).color(gpui::white())),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if hidden {
                    media_cache::reveal(&spoiler_key, cx);
                } else if video {
                    this.show_in_chat(event_id.clone(), cx);
                } else {
                    this.view_picture(media.clone(), window, cx);
                }
            }))
            .into_any_element()
    }

    fn file_row(&self, index: usize, item: &RoomMediaItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let state = media_cache::save_state(&item.media.source, cx);
        let saving = matches!(state, Some(SaveState::Saving));
        let detail = match &state {
            Some(SaveState::Saving) => diddy_i18n::t!("Saving…").to_owned(),
            Some(SaveState::Saved(path)) => {
                diddy_i18n::t!("Saved to {{path}}", path = path.display())
            }
            Some(SaveState::Failed(_)) => diddy_i18n::t!("Download failed").to_owned(),
            None => file_detail(item.media.size, &local_date_label(item.timestamp_ms)),
        };
        let action = |id: &'static str, glyph: Icon, label: &'static str| {
            IconButton::new((id, index), glyph, label)
        };
        let media = item.media.clone();
        let download = action(
            "room-file-download",
            Icon::Download,
            diddy_i18n::t!("Download"),
        )
        .disabled(saving)
        .on_click(move |_, _, cx| media_cache::save(&media, cx));
        let event_id = item.event_id.clone();
        let jump = action(
            "room-file-show",
            Icon::ArrowGoRight,
            diddy_i18n::t!("Show in chat"),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.show_in_chat(event_id.clone(), cx)));
        h_flex()
            .px(px(12.))
            .py(px(8.))
            .gap(px(12.))
            .rounded(radius::ROW)
            .bg(kit::card_fill(&theme))
            .child(icon(Icon::File, px(20.)))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(13.))
                            .child(SharedString::from(item.name().to_owned())),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(fs(12.))
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    ),
            )
            .child(download)
            .child(jump)
            .into_any_element()
    }

    fn media_footer(&self, shown: usize, cx: &mut Context<Self>) -> AnyElement {
        let media = &self.media;
        let footer = footer(
            media.kind,
            shown,
            media.started,
            media.loading,
            media.failed,
            media.next.is_some(),
        );
        let muted = cx.theme().muted_foreground;
        let note = |text: &'static str| div().text_size(fs(13.)).text_color(muted).child(text);
        let retry = footer.retry.then(|| {
            button(
                cx,
                "room-media-retry",
                diddy_i18n::t!("Retry"),
                Tone::Secondary,
                cx.listener(|this, _, _, cx| this.load_media(cx)),
            )
        });
        v_flex()
            .items_center()
            .gap(px(8.))
            .p(px(12.))
            .children(footer.empty.map(note))
            .children(
                footer
                    .error
                    .then(|| kit::error_line(cx, diddy_i18n::t!("Could not load older messages."))),
            )
            .when(footer.spinner, |el| el.child(Spinner::new()))
            .children(retry)
            .children(
                footer
                    .end
                    .then(|| note(diddy_i18n::t!("That is everything in this room."))),
            )
            .into_any_element()
    }
}

/// What goes below the items.
#[derive(Debug, Default, PartialEq, Eq)]
struct Footer {
    /// Says that there is nothing of this kind (so far).
    empty: Option<&'static str>,
    error: bool,
    /// A page is on its way, or will be once the end is scrolled near.
    spinner: bool,
    /// Shows "Retry", which loads the page that failed.
    retry: bool,
    /// The whole history has been looked through.
    end: bool,
}

fn footer(
    kind: RoomMediaKind,
    shown: usize,
    started: bool,
    loading: bool,
    failed: bool,
    has_more: bool,
) -> Footer {
    if loading {
        return Footer {
            spinner: true,
            ..Footer::default()
        };
    }
    Footer {
        // Loading on goes on until something of this kind turns up.
        empty: (started && shown == 0 && !has_more).then(|| empty_text(kind)),
        error: failed,
        spinner: has_more && !failed,
        retry: failed,
        end: started && !failed && !has_more && shown > 0,
    }
}

fn empty_text(kind: RoomMediaKind) -> &'static str {
    match kind {
        RoomMediaKind::Pictures => diddy_i18n::t!("No pictures found yet."),
        RoomMediaKind::Videos => diddy_i18n::t!("No videos found yet."),
        RoomMediaKind::Files => diddy_i18n::t!("No files found yet."),
    }
}

/// "Pictures (12)".
fn chip_label(kind: RoomMediaKind, count: usize) -> String {
    let name = match kind {
        RoomMediaKind::Pictures => diddy_i18n::t!("Pictures"),
        RoomMediaKind::Videos => diddy_i18n::t!("Videos"),
        RoomMediaKind::Files => diddy_i18n::t!("Files"),
    };
    format!("{name} ({count})")
}

/// "1.4 MB · 5 Dec 2026", with what is known.
fn file_detail(size: Option<u64>, date: &str) -> String {
    let size = size.filter(|size| *size > 0).map(format_size);
    size.into_iter()
        .chain((!date.is_empty()).then(|| date.to_owned()))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// How many tiles fit side by side in a page this wide; the full column
/// before the page has been laid out.
fn columns(page_width: f32) -> usize {
    let column = if page_width > 0. {
        (page_width - BESIDE_COLUMN).min(kit::COLUMN_WIDTH)
    } else {
        kit::COLUMN_WIDTH
    };
    (((column + GAP) / ROW).max(1.)) as usize
}

/// The rows of the grid whose thumbnails to load, for a page `scrolled` that
/// far with `height` of it visible (0 before the first layout).
fn rows_to_load(scrolled: f32, height: f32) -> Range<usize> {
    let height = if height > 0. { height } else { 900. };
    let first = ((scrolled - ABOVE_GRID) / ROW).floor().max(0.) as usize;
    let end = ((scrolled + height - ABOVE_GRID) / ROW).ceil().max(0.) as usize;
    first.saturating_sub(MARGIN)..end + MARGIN
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICTURES: RoomMediaKind = RoomMediaKind::Pictures;

    #[test]
    fn the_texts_are_the_previous_clients() {
        let empty = RoomMediaKind::ALL.map(empty_text);
        assert_eq!(
            empty,
            [
                "No pictures found yet.",
                "No videos found yet.",
                "No files found yet."
            ]
        );
        assert_eq!(chip_label(RoomMediaKind::Files, 3), "Files (3)");
    }

    #[test]
    fn while_loading_only_the_spinner_shows() {
        let spinner = Footer {
            spinner: true,
            ..Footer::default()
        };
        assert_eq!(footer(PICTURES, 0, false, true, false, false), spinner);
        assert_eq!(footer(PICTURES, 4, true, true, false, true), spinner);
    }

    #[test]
    fn older_messages_load_until_the_start_of_the_room() {
        let more = footer(PICTURES, 4, true, false, false, true);
        assert!(more.spinner && !more.retry);
        assert!(!more.end && more.empty.is_none() && !more.error);
        // Nothing of this kind so far, but older pages may have some.
        let none_yet = footer(PICTURES, 0, true, false, false, true);
        assert!(none_yet.spinner && none_yet.empty.is_none());

        let done = footer(PICTURES, 4, true, false, false, false);
        assert!(!done.spinner && !done.retry);
        assert!(done.end);

        let none = footer(PICTURES, 0, true, false, false, false);
        assert_eq!(none.empty, Some("No pictures found yet."));
        assert!(!none.end);
    }

    #[test]
    fn failures_can_be_tried_again() {
        // The first page: nothing is known to be empty.
        let first = footer(PICTURES, 0, false, false, true, false);
        assert!(first.error && first.empty.is_none());
        assert!(first.retry && !first.spinner);
        // A later page waits for "Retry" too, instead of loading on.
        let later = footer(PICTURES, 4, true, false, true, true);
        assert!(later.error && !later.end);
        assert!(later.retry && !later.spinner);
    }

    #[test]
    fn a_file_shows_its_size_and_date() {
        assert_eq!(
            file_detail(Some(1_400_000), "5 Dec 2026"),
            "1.4 MB · 5 Dec 2026"
        );
        assert_eq!(file_detail(None, "5 Dec 2026"), "5 Dec 2026");
        assert_eq!(file_detail(Some(0), ""), "");
    }

    #[test]
    fn tiles_fill_the_width() {
        assert_eq!(columns(0.), 6);
        assert_eq!(columns(2000.), 6);
        assert_eq!(columns(BESIDE_COLUMN + 3. * ROW - GAP), 3);
        assert_eq!(columns(100.), 1);
    }

    #[test]
    fn only_rows_near_the_screen_load() {
        let top = rows_to_load(0., 640.);
        assert_eq!(top.start, 0);
        assert!(top.contains(&4) && !top.contains(&20));
        let further = rows_to_load(100. * ROW + ABOVE_GRID, 640.);
        assert_eq!(further, 97..108);
        // Never more than the picture cache holds.
        assert!(rows_to_load(5000., 2160.).len() * 6 < 200);
    }
}
