//! The text of a code block as a unit of the message's selection: GPUI's
//! `StyledText` with the selection painted behind it and the mouse listening.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, CursorStyle, Element, ElementId, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, IntoElement, LayoutId, Pixels, SharedString,
    Style, StyledText, Window, point, px, size,
};

use super::code::Lines;
use super::inline::{Geometry, selection_quads};
use super::select;
use super::selectable::{SelectionHandle, UnitText};

/// What of a code block is laid out.
pub enum Shown {
    /// All that the block has room for.
    Whole(StyledText),
    /// The lines on screen.
    InView(InView),
}

/// A long block of which only the lines on screen are laid out and painted. It
/// takes the room of all of them, and is one unit of the selection.
pub struct InView {
    lines: Rc<Lines>,
    width: KeptWidth,
    /// The highlighted text of these bytes of the code.
    styled: Box<dyn Fn(Range<usize>) -> StyledText>,
}

impl InView {
    pub fn new(
        lines: Rc<Lines>,
        width: KeptWidth,
        styled: impl Fn(Range<usize>) -> StyledText + 'static,
    ) -> Self {
        Self {
            lines,
            width,
            styled: Box::new(styled),
        }
    }
}

/// The width of a block's longest line, kept from frame to frame because every
/// line has to be shaped for it.
#[derive(Clone, Debug, Default)]
pub struct KeptWidth(Rc<Cell<Option<Measured>>>);

#[derive(Clone, Copy, Debug)]
struct Measured {
    font_size: Pixels,
    width: Pixels,
}

impl KeptWidth {
    fn of(&self, text: &SharedString, window: &Window) -> Pixels {
        let style = window.text_style();
        let font_size = style.font_size.to_pixels(window.rem_size());
        if let Some(kept) = self.0.get()
            && kept.font_size == font_size
        {
            return kept.width;
        }
        let mut run = style.to_run(text.len());
        run.font.family = SharedString::from(crate::assets::MONO_FONT);
        let lines = window
            .text_system()
            .shape_text(text.clone(), font_size, &[run], None, None)
            .unwrap_or_default();
        let height = line_height(window);
        let width = lines
            .iter()
            .fold(px(0.), |width, line| width.max(line.size(height).width))
            .ceil();
        self.0.set(Some(Measured { font_size, width }));
        width
    }

    /// A line turned out `width` wide, as when a font for its characters was
    /// loaded after the measurement: the next frame has room for it.
    fn at_least(&self, width: Pixels) {
        if let Some(kept) = self.0.get()
            && kept.width < width
        {
            self.0.set(Some(Measured { width, ..kept }));
        }
    }
}

/// The height GPUI gives a line of text in the current style.
fn line_height(window: &Window) -> Pixels {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    window.pixel_snap(
        style
            .line_height
            .to_pixels(font_size.into(), window.rem_size()),
    )
}

pub struct CodeText {
    id: ElementId,
    shown: Shown,
    text: SharedString,
    selection: SelectionHandle,
    unit: usize,
    color: Hsla,
    on_paint: Option<OnPaint>,
}

/// What to do when the code is painted.
pub type OnPaint = Box<dyn FnOnce(&mut Window, &mut App)>;

impl CodeText {
    /// `shown` is `text` or some of its lines, highlighted; `text` is what a
    /// selection copies from, and `color` paints it.
    pub fn new(
        id: impl Into<ElementId>,
        shown: Shown,
        text: SharedString,
        selection: SelectionHandle,
        unit: usize,
        color: Hsla,
    ) -> Self {
        Self {
            id: id.into(),
            shown,
            text,
            selection,
            unit,
            color,
            on_paint: None,
        }
    }

    /// Calls `on_paint` once the code is on screen, not while it is only built.
    pub fn on_first_paint(mut self, on_paint: Option<OnPaint>) -> Self {
        self.on_paint = on_paint;
        self
    }
}

pub struct Painted {
    selection: Vec<gpui::PaintQuad>,
    hitbox: Hitbox,
    /// The lines on screen of [`Shown::InView`].
    lines: Option<AnyElement>,
}

impl Element for CodeText {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        match &mut self.shown {
            Shown::Whole(styled) => styled.request_layout(None, inspector_id, window, cx),
            Shown::InView(code) => {
                let width = code.width.of(&self.text, window);
                let all = size(width, line_height(window) * code.lines.count() as f32);
                // Measured like a text, so it is placed like one.
                let id = window.request_keyed_measured_layout(
                    Style::default(),
                    all,
                    move |_, _, _, _| all,
                );
                (id, ())
            }
        }
    }

    fn prepaint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Painted {
        let (layout, unit_text, part, lines) = match &mut self.shown {
            Shown::Whole(styled) => {
                styled.prepaint(None, inspector_id, bounds, &mut (), window, cx);
                let text = UnitText::Code(self.text.clone());
                (styled.layout().clone(), text, 0..self.text.len(), None)
            }
            Shown::InView(code) => {
                let line_height = line_height(window);
                let clip = window.content_mask().bounds;
                let view =
                    f32::from(clip.top() - bounds.top())..f32::from(clip.bottom() - bounds.top());
                let rows = code.lines.in_view(view, f32::from(line_height));
                let part = code.lines.bytes(&rows);
                let styled = (code.styled)(part.clone());
                let layout = styled.layout().clone();
                let mut element = styled.into_any_element();
                element.prepaint_as_root(
                    point(
                        bounds.left(),
                        bounds.top() + line_height * rows.start as f32,
                    ),
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    window,
                    cx,
                );
                code.width.at_least(layout.bounds().size.width);
                let text = UnitText::CodeInView {
                    text: self.text.clone(),
                    lines: code.lines.clone(),
                    rows,
                };
                (layout, text, part, Some(element))
            }
        };
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.selection
            .register(self.unit, bounds, hitbox.clone(), layout.clone(), unit_text);
        let selection = self
            .selection
            .range_in(self.unit)
            .and_then(|range| select::within(&range, &part))
            .map(|range| selection_quads(&Geometry::of(&layout), &range, self.color))
            .unwrap_or_default();
        Painted {
            selection,
            hitbox,
            lines,
        }
    }

    fn paint(
        &mut self,
        _global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        painted: &mut Painted,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(on_paint) = self.on_paint.take() {
            on_paint(window, cx);
        }
        for quad in painted.selection.drain(..) {
            window.paint_quad(quad);
        }
        match (&mut self.shown, &mut painted.lines) {
            (Shown::InView(_), Some(lines)) => lines.paint(window, cx),
            (Shown::InView(_), None) => {}
            (Shown::Whole(styled), _) => {
                styled.paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
            }
        }
        window.set_cursor_style(CursorStyle::IBeam, &painted.hitbox);
    }
}
