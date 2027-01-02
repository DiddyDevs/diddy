//! The element that draws a paragraph of formatted text as one flow.
//!
//! GPUI shapes and wraps the text (`StyledText`), so bold words, links and code
//! sit in the same line box and wrap like prose. What a text style cannot draw is
//! painted from the laid-out text: the border around inline code, mention pills
//! and spoiler boxes behind it, custom emoji on top of the spaces reserved for
//! them, and a cover over a spoiler that is still hidden. Clicks and hover are
//! resolved against the same ranges.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use crate::theme::img;
use diddy_core::{FetchFormat, MediaSourceRef};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges, Element,
    ElementId, Font, FontWeight, Global, GlobalElementId, HighlightStyle, Hitbox, HitboxBehavior,
    Hsla, ImageSource, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, SharedString, Size, StrikethroughStyle,
    StyledText, TextLayout, UnderlineStyle, Window, div, point, px, quad, size,
};

use crate::theme::{Theme, fs};
use crate::{animations, media_cache};

use super::flow::{
    self, Action, BoxKind, Flow, FlowContext, Look, MentionContext, Segment, SlotContent,
    VisualLine,
};
use super::parse::{InlineImage, InlineRun, Mention};
use super::selectable::{SelectionHandle, UnitText};

/// The theme colours a paragraph needs.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub link: Hsla,
    pub muted: Hsla,
    pub code_fill: Hsla,
    pub code_line: Hsla,
    pub code_text: Hsla,
    pub mention_fill: Hsla,
    pub mention_text: Hsla,
    pub own_fill: Hsla,
    pub own_text: Hsla,
    pub spoiler_fill: Hsla,
    /// Behind selected text.
    pub selection: Hsla,
}

impl Palette {
    pub fn of(theme: &Theme) -> Self {
        Self {
            link: theme.link,
            muted: theme.muted_foreground,
            code_fill: theme.surface_variant,
            code_line: theme.surface_variant_line,
            code_text: theme.surface_variant_on,
            mention_fill: theme.primary_container,
            mention_text: theme.primary_on_container,
            own_fill: theme.primary,
            own_text: theme.primary_foreground,
            spoiler_fill: theme.surface_variant_active,
            selection: theme.selection,
        }
    }

    fn text_of(&self, kind: BoxKind) -> Option<Hsla> {
        match kind {
            BoxKind::Code => Some(self.code_text),
            BoxKind::Mention => Some(self.mention_text),
            BoxKind::MentionOwn => Some(self.own_text),
            BoxKind::Spoiler => None,
        }
    }

    /// Fill and border of a box.
    fn fill_of(&self, kind: BoxKind) -> (Hsla, Option<Hsla>) {
        match kind {
            BoxKind::Code => (self.code_fill, Some(self.code_line)),
            BoxKind::Mention => (self.mention_fill, None),
            BoxKind::MentionOwn => (self.own_fill, None),
            BoxKind::Spoiler => (self.spoiler_fill, None),
        }
    }
}

/// What clicking a mention does.
pub type MentionHandler = Rc<dyn Fn(Mention, &mut Window, &mut App)>;

/// How the app resolves what a paragraph points at.
#[derive(Clone)]
pub struct Env {
    pub mentions: MentionContext,
    pub on_mention: MentionHandler,
    /// The spoilers revealed so far, as `scope#ordinal`.
    pub revealed: Rc<RefCell<HashSet<String>>>,
    /// The selection of the message the paragraph is part of.
    pub selection: SelectionHandle,
}

/// Room that the last line of a text leaves for what is drawn into its corner:
/// as wide as `text` at `size` (in px at 100 %), and `extra` px.
#[derive(Clone, Debug, PartialEq)]
pub struct EndRoom {
    pub text: SharedString,
    pub size: f32,
    pub extra: f32,
}

/// What a paragraph is drawn from.
pub enum Source {
    /// The flow is built in every frame, for it depends on more than the runs.
    Runs(Vec<InlineRun>),
    /// The flow of runs that are fixed ([`flow::is_fixed`]), built once.
    Fixed(Rc<Flow>),
}

/// A paragraph of runs, drawn as one flow.
pub struct InlineFlow {
    id: ElementId,
    source: Source,
    palette: Palette,
    env: Env,
    scope: String,
    /// The paragraph's place among the text units of the message.
    unit: usize,
    end: Option<EndRoom>,
}

impl InlineFlow {
    /// `scope` tells this paragraph's spoilers from those of the others in the message.
    pub fn new(
        id: impl Into<ElementId>,
        scope: String,
        source: Source,
        palette: Palette,
        env: Env,
        unit: usize,
    ) -> Self {
        Self {
            id: id.into(),
            source,
            palette,
            env,
            scope,
            unit,
            end: None,
        }
    }

    /// Leaves room after the text.
    pub fn ending(mut self, end: Option<EndRoom>) -> Self {
        self.end = end;
        self
    }
}

/// What survives from frame to frame.
#[derive(Default, Clone)]
struct Interaction {
    /// The index of the link target under the pointer.
    hovered: Rc<Cell<Option<usize>>>,
    /// The index of the target the left button went down on.
    pressed: Rc<Cell<Option<usize>>>,
}

pub struct Laid {
    /// Shared with the selection.
    flow: Rc<Flow>,
    styled: StyledText,
}

pub struct Painted {
    quads: Vec<gpui::PaintQuad>,
    /// Over the text and the images: spoilers that have not been revealed.
    covers: Vec<gpui::PaintQuad>,
    selection: Vec<gpui::PaintQuad>,
    /// Click and hover areas, innermost first.
    areas: Rc<Vec<Area>>,
    hitbox: Hitbox,
    images: Vec<AnyElement>,
    actions: Rc<Vec<Action>>,
}

struct Area {
    bounds: Bounds<Pixels>,
    target: usize,
}

impl Element for InlineFlow {
    type RequestLayoutState = Laid;
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Laid) {
        let hovered = match global_id {
            Some(id) => window.with_element_state::<Interaction, _>(id, |state, _| {
                let state = state.unwrap_or_default();
                (state.hovered.get(), state)
            }),
            None => None,
        };

        let style = window.text_style();
        let font_size = f32::from(style.font_size.to_pixels(window.rem_size()));
        // The size a note is drawn at (`note_element`).
        let note_size = f32::from(fs(flow::NOTE_SIZE).to_pixels(window.rem_size()));
        // Fixed runs have nothing that is looked up below.
        let runs: &[InlineRun] = match &self.source {
            Source::Runs(runs) => runs,
            Source::Fixed(_) => &[],
        };
        let has_slots = runs
            .iter()
            .any(|run| run.style.muted || run.image.as_ref().is_some_and(|image| image.emoticon));
        let (wide, narrow) = if has_slots || self.end.is_some() {
            (
                measure(window, cx, flow::WIDE_SPACE),
                measure(window, cx, flow::PAD),
            )
        } else {
            (0., 0.)
        };

        let revealed = flow::revealed_ordinals(&self.env.revealed.borrow(), &self.scope);
        let is_revealed = move |ordinal: usize| revealed.contains(&ordinal);
        let notes: Vec<(String, f32)> = if has_slots {
            runs.iter()
                .filter(|run| run.style.muted)
                .map(|run| {
                    (
                        run.text.clone(),
                        measure_text(window, cx, &run.text, note_size),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        let spaces =
            |width: f32| flow::spacer_for(width, &[(flow::WIDE_SPACE, wide), (flow::PAD, narrow)]);
        let reserve = |content: &SlotContent| {
            let width = match content {
                SlotContent::Emoticon(image) => flow::emoticon_size(image, font_size).0,
                SlotContent::Note(text) => notes
                    .iter()
                    .find(|(note, _)| note == text)
                    .map_or(0., |(_, width)| *width),
                SlotContent::Room => 0.,
            };
            spaces(width)
        };
        let failed_images: HashSet<&str> = if has_slots {
            runs.iter()
                .filter_map(|run| run.image.as_ref())
                .filter(|image| image.emoticon)
                .filter(|image| {
                    let (source, format) = emoticon_source(image);
                    let failed = media_cache::failed(&source, format, cx);
                    if failed {
                        // Its name stands there, so nothing else asks for
                        // the picture again.
                        media_cache::text_picture(source, format, Some(window.current_view()), cx);
                    }
                    failed
                })
                .map(|image| image.mxc.as_str())
                .collect()
        } else {
            HashSet::new()
        };
        let failed = |image: &InlineImage| failed_images.contains(image.mxc.as_str());
        let mut flow = match &self.source {
            Source::Fixed(flow) => flow.clone(),
            Source::Runs(runs) => Rc::new(flow::build(
                runs,
                &FlowContext {
                    mentions: &self.env.mentions,
                    revealed: &is_revealed,
                    reserve: &reserve,
                    failed: &failed,
                },
            )),
        };
        if flow.text.is_empty() {
            let flow = Rc::make_mut(&mut flow);
            // Nothing to draw, but the paragraph still needs a line.
            flow.text.push('\u{200B}');
            flow.parts.push(flow::Part {
                range: 0..flow.text.len(),
                look: Look::default(),
            });
        }
        if let Some(end) = &self.end {
            let size = f32::from(fs(end.size).to_pixels(window.rem_size()));
            let width = measure_text(window, cx, &end.text, size) + end.extra;
            // A copy: how wide the room is can change.
            Rc::make_mut(&mut flow).leave_room(&spaces(width));
        }

        let hovered_range = hovered
            .and_then(|index| flow.targets.get(index))
            .filter(|target| matches!(target.action, Action::Url(_)))
            .map(|target| target.range.clone());
        let parts = flow::with_hover(&flow.parts, hovered_range.as_ref());
        let highlights = parts
            .iter()
            .map(|part| (part.range.clone(), highlight(&part.look, &self.palette)));
        let families: Vec<_> = parts
            .iter()
            .filter(|part| part.look.code)
            .map(|part| {
                (
                    part.range.clone(),
                    SharedString::from(crate::assets::MONO_FONT),
                )
            })
            .collect();
        let mut styled = StyledText::new(flow.text.clone())
            .with_highlights(highlights.collect::<Vec<_>>())
            .with_font_family_overrides(families);
        let (layout_id, ()) = styled.request_layout(None, inspector_id, window, cx);
        (layout_id, Laid { flow, styled })
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Laid,
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        laid.styled
            .prepaint(None, inspector_id, bounds, &mut (), window, cx);
        let flow = &laid.flow;
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let selection = &self.env.selection;
        selection.register(
            self.unit,
            bounds,
            hitbox.clone(),
            laid.styled.layout().clone(),
            UnitText::Flow(laid.flow.clone()),
        );
        let selected_range = selection.range_in(self.unit);
        let needs_geometry = !flow.boxes.is_empty()
            || !flow.targets.is_empty()
            || !flow.slots.is_empty()
            || selected_range.is_some();
        let geometry = needs_geometry.then(|| Geometry::of(laid.styled.layout()));
        let font_size = if !flow.slots.is_empty() {
            f32::from(window.text_style().font_size.to_pixels(window.rem_size()))
        } else {
            0.
        };

        // Boxes, outermost first so that a code chip stays on a spoiler's fill.
        let mut quads = Vec::new();
        let mut covers = Vec::new();
        if let Some(geometry) = geometry.as_ref()
            && !flow.boxes.is_empty()
        {
            let mut boxes: Vec<_> = flow.boxes.iter().collect();
            boxes.sort_by_key(|span| std::cmp::Reverse(span.range.len()));
            for span in boxes {
                let (fill, line) = self.palette.fill_of(span.kind);
                // Nothing shines through a cover, whatever the theme's colour.
                let fill = if span.covers { fill.alpha(1.) } else { fill };
                let quads = if span.covers { &mut covers } else { &mut quads };
                for segment in geometry.segments(&span.range) {
                    quads.push(box_quad(geometry, &segment, span.kind, fill, line));
                }
            }
        }

        // Click and hover areas, innermost first.
        let mut areas = Vec::new();
        if let Some(geometry) = geometry.as_ref()
            && !flow.targets.is_empty()
        {
            let mut targets: Vec<_> = flow.targets.iter().enumerate().collect();
            targets.sort_by_key(|(_, target)| target.range.len());
            for (index, target) in targets {
                for segment in geometry.segments(&target.range) {
                    areas.push(Area {
                        bounds: geometry.bounds_of(&segment),
                        target: index,
                    });
                }
            }
        }

        // Custom emoji go on top of the spaces reserved for them.
        let mut images = Vec::new();
        if let Some(geometry) = geometry.as_ref() {
            let covered = |slot: &&flow::Slot| {
                let over = |span: &flow::BoxSpan| {
                    span.covers
                        && span.range.start <= slot.range.start
                        && slot.range.end <= span.range.end
                };
                flow.boxes.iter().any(over)
            };
            for slot in flow.slots.iter().filter(|slot| !covered(slot)) {
                let image = match &slot.content {
                    SlotContent::Emoticon(image) => image,
                    SlotContent::Note(text) => {
                        if let Some(element) =
                            note_element(geometry, slot, text, font_size, &self.palette, window, cx)
                        {
                            images.push(element);
                        }
                        continue;
                    }
                    SlotContent::Room => continue,
                };
                let view = Some(window.current_view());
                let moving = animations::emoticon(&image.mxc, EMOTICON_PIXELS, view, cx);
                let (source, format) = emoticon_source(image);
                let Some(picture) =
                    moving.or_else(|| media_cache::text_picture(source, format, view, cx))
                else {
                    continue;
                };
                let Some(segment) = geometry.segments(&slot.range).into_iter().next() else {
                    continue;
                };
                let (width, height) = flow::emoticon_size(image, font_size);
                let cell = geometry.bounds_of(&segment);
                let top = cell.origin.y + (cell.size.height - px(height)) / 2.;
                let origin = point(cell.origin.x + (cell.size.width - px(width)) / 2., top);
                let mut element = div()
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(4.))
                    .overflow_hidden()
                    .child(
                        img(ImageSource::from(picture))
                            .w(px(width))
                            .h(px(height))
                            .object_fit(gpui::ObjectFit::Contain),
                    )
                    .into_any_element();
                element.prepaint_as_root(
                    origin,
                    size(
                        gpui::AvailableSpace::Definite(px(width)),
                        gpui::AvailableSpace::Definite(px(height)),
                    ),
                    window,
                    cx,
                );
                images.push(element);
            }
        }

        let selected = match (geometry.as_ref(), selected_range) {
            (Some(geometry), Some(range)) => {
                selection_quads(geometry, &range, self.palette.selection)
            }
            _ => Vec::new(),
        };

        Painted {
            quads,
            covers,
            selection: selected,
            areas: Rc::new(areas),
            hitbox,
            images,
            actions: Rc::new(flow.targets.iter().map(|t| t.action.clone()).collect()),
        }
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        laid: &mut Laid,
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        for quad in painted.quads.drain(..) {
            window.paint_quad(quad);
        }
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        laid.styled
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
        for image in &mut painted.images {
            image.paint(window, cx);
        }
        for quad in painted.covers.drain(..) {
            window.paint_quad(quad);
        }

        let Some(global_id) = global_id else { return };
        let interaction = window.with_element_state::<Interaction, _>(global_id, |state, _| {
            let state = state.unwrap_or_default();
            (state.clone(), state)
        });
        window.set_cursor_style(CursorStyle::IBeam, &painted.hitbox);
        if painted.actions.is_empty() {
            return;
        }

        let view = window.current_view();
        let target_at = {
            let areas = painted.areas.clone();
            move |position: Point<Pixels>| {
                areas
                    .iter()
                    .find(|area| area.bounds.contains(&position))
                    .map(|area| area.target)
            }
        };
        if target_at(window.mouse_position()).is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, &painted.hitbox);
        }

        window.on_mouse_event({
            let hitbox = painted.hitbox.clone();
            let target_at = target_at.clone();
            let pressed = interaction.pressed.clone();
            move |event: &MouseDownEvent, phase, window, _| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                {
                    pressed.set(target_at(event.position));
                }
            }
        });

        let on_mention = self.env.on_mention.clone();
        let revealed = self.env.revealed.clone();
        let scope = self.scope.clone();
        let actions = painted.actions.clone();
        let selection = self.env.selection.clone();
        window.on_mouse_event({
            let hitbox = painted.hitbox.clone();
            let target_at = target_at.clone();
            let pressed = interaction.pressed.clone();
            move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                let down = pressed.take();
                // A drag over a link selects its text, and a double click its
                // word; neither follows the link.
                if !hitbox.is_hovered(window) || selection.moved() || event.click_count > 1 {
                    return;
                }
                let Some(target) = target_at(event.position).filter(|t| Some(*t) == down) else {
                    return;
                };
                match actions.get(target) {
                    Some(Action::Url(url)) if flow::is_web_link(url) => cx.open_url(url),
                    Some(Action::Mention(mention)) => on_mention(mention.clone(), window, cx),
                    Some(Action::Reveal(ordinal)) => {
                        revealed
                            .borrow_mut()
                            .insert(flow::reveal_key(&scope, *ordinal));
                        cx.notify(view);
                    }
                    _ => {}
                }
            }
        });

        // Links are underlined while the pointer is over them.
        if painted
            .actions
            .iter()
            .any(|action| matches!(action, Action::Url(_)))
        {
            window.on_mouse_event({
                let hitbox = painted.hitbox.clone();
                let hovered = interaction.hovered.clone();
                let actions = painted.actions.clone();
                move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let now = hitbox
                        .is_hovered(window)
                        .then(|| target_at(event.position))
                        .flatten()
                        .filter(|target| matches!(actions.get(*target), Some(Action::Url(_))));
                    if now != hovered.get() {
                        hovered.set(now);
                        cx.notify(view);
                    }
                }
            });
        }
    }
}

/// Cached glyph/note advances keyed by font, pixel size and text so scrolling
/// edited messages or custom emoji does not re-shape identical spacers.
#[derive(Default)]
struct MeasureCache(HashMap<(Font, u32, String), f32>);

impl Global for MeasureCache {}

const MEASURE_CACHE_LIMIT: usize = 128;

fn cached_advance(window: &mut Window, cx: &mut App, text: &str, font_size: Pixels) -> f32 {
    let style = window.text_style();
    let key = (
        style.font(),
        f32::from(font_size).to_bits(),
        text.to_owned(),
    );
    if let Some(width) = cx
        .try_global::<MeasureCache>()
        .and_then(|cache| cache.0.get(&key).copied())
    {
        return width;
    }
    let shared = SharedString::from(text.to_owned());
    let run = style.to_run(shared.len());
    let width = f32::from(
        window
            .text_system()
            .shape_line(shared, font_size, &[run], None)
            .width,
    );
    let cache = cx.default_global::<MeasureCache>();
    if cache.0.len() >= MEASURE_CACHE_LIMIT {
        cache.0.clear();
    }
    cache.0.insert(key, width);
    width
}

/// The advance of `character` in the current font.
fn measure(window: &mut Window, cx: &mut App, character: char) -> f32 {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let mut buf = [0u8; 4];
    cached_advance(window, cx, character.encode_utf8(&mut buf), font_size)
}

/// The advance of `text` in the current font at `font_size` pixels.
fn measure_text(window: &mut Window, cx: &mut App, text: &str, font_size: f32) -> f32 {
    cached_advance(window, cx, text, px(font_size))
}

/// A note drawn smaller on the room reserved for it, on the text's baseline.
fn note_element(
    geometry: &Geometry,
    slot: &flow::Slot,
    text: &str,
    font_size: f32,
    palette: &Palette,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let segment = geometry.segments(&slot.range).into_iter().next()?;
    let line = geometry.lines.get(segment.row)?;
    let cell = geometry.bounds_of(&segment);
    let note_size = f32::from(fs(flow::NOTE_SIZE).to_pixels(window.rem_size()));
    let scale = note_size / font_size.max(1.);
    let ascent = line.layout.ascent();
    let height = (ascent + line.layout.descent()) * scale;
    // The cell's top is where the line's ascent starts; both texts share the baseline.
    let origin = point(cell.origin.x, cell.origin.y + ascent - ascent * scale);
    let mut element = div()
        .text_size(fs(flow::NOTE_SIZE))
        .line_height(height)
        .font_weight(FontWeight::NORMAL)
        .text_color(palette.muted)
        .whitespace_nowrap()
        .child(SharedString::from(text.to_owned()))
        .into_any_element();
    element.prepaint_as_root(
        origin,
        size(
            gpui::AvailableSpace::Definite(cell.size.width + px(4.)),
            gpui::AvailableSpace::Definite(height),
        ),
        window,
        cx,
    );
    Some(element)
}

/// The longer side of the copy of a custom emoji that is drawn.
const EMOTICON_PIXELS: u32 = 64;

/// Where a custom emoji is fetched from: a small server-side scaled copy.
fn emoticon_source(image: &InlineImage) -> (MediaSourceRef, FetchFormat) {
    (
        MediaSourceRef::Plain(image.mxc.clone()),
        FetchFormat::Thumbnail {
            width: EMOTICON_PIXELS,
            height: EMOTICON_PIXELS,
        },
    )
}

/// The text style of a part.
fn highlight(look: &Look, palette: &Palette) -> HighlightStyle {
    let sender = look.foreground.as_deref().and_then(parse_color);
    let color = if let Some(color) = sender {
        Some(color)
    } else if let Some(kind) = look.boxed {
        palette.text_of(kind)
    } else if look.link {
        Some(palette.link)
    } else {
        None
    };
    let weight = if look.bold {
        Some(FontWeight::BOLD)
    } else if matches!(look.boxed, Some(BoxKind::Mention | BoxKind::MentionOwn)) {
        Some(FontWeight::MEDIUM)
    } else {
        None
    };
    HighlightStyle {
        color,
        font_weight: weight,
        font_style: look.italic.then_some(gpui::FontStyle::Italic),
        background_color: look
            .background
            .as_deref()
            .filter(|_| !look.hidden)
            .and_then(parse_color),
        // A transparent `color` would be mixed into the text's and change nothing.
        fade_out: look.hidden.then_some(1.),
        underline: (look.underline || look.hovered).then_some(UnderlineStyle {
            color: None,
            thickness: px(1.),
            wavy: false,
        }),
        strikethrough: look.strike.then_some(StrikethroughStyle {
            color: None,
            thickness: px(1.),
        }),
    }
}

/// `#rgb` and `#rrggbb` (`#rrggbbaa`) as the sender wrote them.
pub(super) fn parse_color(value: &str) -> Option<Hsla> {
    let raw = value.strip_prefix('#')?;
    let expanded = if raw.len() == 3 {
        raw.chars().flat_map(|c| [c, c]).collect::<String>()
    } else {
        raw.to_owned()
    };
    if !matches!(expanded.len(), 6 | 8) || !expanded.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let digits = u32::from_str_radix(&expanded[..6], 16).ok()?;
    let color: Hsla = gpui::rgb(digits).into();
    match expanded.get(6..8) {
        Some(alpha) => Some(color.opacity(u8::from_str_radix(alpha, 16).ok()? as f32 / 255.)),
        None => Some(color),
    }
}

/// The laid-out lines of a paragraph.
pub(super) struct Geometry {
    origin: Point<Pixels>,
    line_height: Pixels,
    lines: Vec<Line>,
    visual: Vec<VisualLine>,
}

struct Line {
    layout: std::sync::Arc<gpui::WrappedLineLayout>,
    /// Where the logical line this visual line belongs to starts in the flow.
    logical_start: usize,
}

impl Geometry {
    pub(super) fn of(layout: &TextLayout) -> Self {
        let bounds = layout.bounds();
        let mut lines = Vec::new();
        let mut visual = Vec::new();
        let mut row = 0;
        let mut logical_start = 0;
        for wrapped in layout.line_layouts() {
            let mut start = 0;
            let boundaries = wrapped
                .wrap_boundaries()
                .iter()
                .map(|boundary| wrapped.runs()[boundary.run_ix].glyphs[boundary.glyph_ix].index);
            for end in boundaries.chain([wrapped.len()]) {
                visual.push(VisualLine {
                    range: logical_start + start..logical_start + end,
                    row,
                });
                lines.push(Line {
                    layout: wrapped.clone(),
                    logical_start,
                });
                row += 1;
                start = end;
            }
            logical_start += wrapped.len() + 1;
        }
        Self {
            origin: bounds.origin,
            line_height: layout.line_height(),
            lines,
            visual,
        }
    }

    pub(super) fn segments(&self, range: &std::ops::Range<usize>) -> Vec<Segment> {
        flow::segments(range, &self.visual, &|line, index| {
            let Some(found) = self.lines.get(line.row) else {
                return 0.;
            };
            let unwrapped = &found.layout.unwrapped_layout;
            let local = |at: usize| at.saturating_sub(found.logical_start);
            f32::from(
                unwrapped.x_for_index(local(index))
                    - unwrapped.x_for_index(local(line.range.start)),
            )
        })
    }

    /// The area of a segment: its line's content height.
    fn bounds_of(&self, segment: &Segment) -> Bounds<Pixels> {
        let Some(line) = self.lines.get(segment.row) else {
            return Bounds::default();
        };
        let content = line.layout.ascent() + line.layout.descent();
        let top = self.origin.y
            + self.line_height * segment.row as f32
            + (self.line_height - content) / 2.;
        Bounds::new(
            point(self.origin.x + px(segment.x), top),
            Size {
                width: px(segment.width),
                height: content,
            },
        )
    }
}

/// How far a mention pill reaches into the spaces around it.
const PILL_OVERHANG: f32 = 2.;

/// A box around one segment: rounded and bordered where the range starts and ends.
fn box_quad(
    geometry: &Geometry,
    segment: &Segment,
    kind: BoxKind,
    fill: Hsla,
    line: Option<Hsla>,
) -> gpui::PaintQuad {
    let mut bounds = geometry.bounds_of(segment);
    let mut radius = px(4.);
    if matches!(kind, BoxKind::Mention | BoxKind::MentionOwn) {
        // A pill: round ends need some room beside the name, which the space
        // between words has.
        let room = |on: bool| if on { px(PILL_OVERHANG) } else { px(0.) };
        bounds.origin.x -= room(segment.first);
        bounds.size.width += room(segment.first) + room(segment.last);
        radius = bounds.size.height / 2.;
    }
    let round = |on: bool| if on { radius } else { px(0.) };
    let border = |on: bool| if on && line.is_some() { px(1.) } else { px(0.) };
    quad(
        bounds,
        Corners {
            top_left: round(segment.first),
            bottom_left: round(segment.first),
            top_right: round(segment.last),
            bottom_right: round(segment.last),
        },
        fill,
        Edges {
            top: border(true),
            bottom: border(true),
            left: border(segment.first),
            right: border(segment.last),
        },
        line.unwrap_or_else(gpui::transparent_black),
        BorderStyle::Solid,
    )
}

/// The rectangles behind the selected `range` of a text: full line height,
/// one per line it touches.
pub(super) fn selection_quads(
    geometry: &Geometry,
    range: &std::ops::Range<usize>,
    color: Hsla,
) -> Vec<gpui::PaintQuad> {
    geometry
        .segments(range)
        .iter()
        .map(|segment| {
            gpui::fill(
                Bounds::new(
                    point(
                        geometry.origin.x + px(segment.x),
                        geometry.origin.y + geometry.line_height * segment.row as f32,
                    ),
                    size(px(segment.width), geometry.line_height),
                ),
                color,
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_text_has_no_colour_left() {
        let palette = Palette::of(&Theme::light(None));
        let drawn = |look: &Look| {
            let text = gpui::TextStyle {
                color: gpui::black(),
                ..Default::default()
            };
            text.highlight(highlight(look, &palette))
        };
        let look = Look {
            foreground: Some("#ff0000".into()),
            background: Some("#00ff00".into()),
            ..Look::default()
        };
        assert_eq!(drawn(&look).color.a, 1.);
        assert!(drawn(&look).background_color.is_some());
        for look in [look, Look::default()] {
            let hidden = drawn(&Look {
                hidden: true,
                ..look
            });
            assert_eq!(hidden.color.a, 0.);
            assert_eq!(hidden.background_color, None);
        }
    }
}
