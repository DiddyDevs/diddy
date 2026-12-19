//! Layout of a multi-line text: logical lines (split at `\n`) that wrap into
//! visual rows. Turns byte offsets into positions and back, for the cursor,
//! the selection, mouse clicks and up/down movement.
//!
//! All positions are relative to the top left of the text.

use std::ops::Range;

use gpui::{
    App, Bounds, Pixels, Point, SharedString, TextAlign, TextRun, Window, WrappedLine, point, px,
    size,
};

/// Width added to the selection of a line break, so a selected newline shows.
const NEWLINE_WIDTH: f32 = 6.;

/// One visual row. Offsets are bytes into the logical line it belongs to.
#[derive(Clone, Copy, Debug)]
struct Row {
    line: usize,
    start: usize,
    end: usize,
    /// The last row of its logical line.
    last: bool,
}

pub(super) struct TextLayout {
    lines: Vec<WrappedLine>,
    /// Byte offset of each logical line in the whole text.
    starts: Vec<usize>,
    rows: Vec<Row>,
    /// Index into `rows` of the first row of each logical line.
    first_row: Vec<usize>,
    line_height: Pixels,
}

impl TextLayout {
    /// Shapes `text`, wrapped at `wrap_width`.
    pub fn shape(
        text: SharedString,
        font_size: Pixels,
        runs: &[TextRun],
        wrap_width: Pixels,
        line_height: Pixels,
        window: &Window,
    ) -> Self {
        let starts = line_starts(&text);
        let lines = window
            .text_system()
            .shape_text(text, font_size, runs, Some(wrap_width), None)
            .map(|lines| lines.into_iter().collect::<Vec<_>>())
            .unwrap_or_default();
        Self::new(lines, starts, line_height)
    }

    fn new(lines: Vec<WrappedLine>, starts: Vec<usize>, line_height: Pixels) -> Self {
        let mut rows = Vec::new();
        let mut first_row = Vec::new();
        for (index, line) in lines.iter().enumerate() {
            first_row.push(rows.len());
            let layout = &line.unwrapped_layout;
            let mut row_start = 0;
            for boundary in &line.wrap_boundaries {
                let end = layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                rows.push(Row {
                    line: index,
                    start: row_start,
                    end,
                    last: false,
                });
                row_start = end;
            }
            rows.push(Row {
                line: index,
                start: row_start,
                end: layout.len,
                last: true,
            });
        }
        Self {
            lines,
            starts,
            rows,
            first_row,
            line_height,
        }
    }

    pub fn line_height(&self) -> Pixels {
        self.line_height
    }

    pub fn row_count(&self) -> usize {
        self.rows.len().max(1)
    }

    pub fn height(&self) -> Pixels {
        self.line_height * self.row_count() as f32
    }

    /// The row the cursor at `offset` is drawn in. A cursor at a wrap point
    /// belongs to the row that starts there.
    fn row_for_offset(&self, offset: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let line = self
            .starts
            .partition_point(|&start| start <= offset)
            .saturating_sub(1)
            .min(self.lines.len() - 1);
        let local = offset - self.starts[line].min(offset);
        let first = self.first_row[line];
        let count = self.rows[first..]
            .iter()
            .take_while(|row| row.line == line)
            .count();
        let in_line = self.rows[first..first + count]
            .iter()
            .rposition(|row| row.start <= local)
            .unwrap_or(0);
        first + in_line
    }

    fn x_in_row(&self, row: Row, local: usize) -> Pixels {
        let layout = &self.lines[row.line].unwrapped_layout;
        layout.x_for_index(local.clamp(row.start, row.end)) - layout.x_for_index(row.start)
    }

    /// Top left of the cursor at `offset`.
    pub fn point_for_offset(&self, offset: usize) -> Point<Pixels> {
        if self.lines.is_empty() {
            return point(px(0.), px(0.));
        }
        let row_ix = self.row_for_offset(offset);
        let row = self.rows[row_ix];
        let local = offset.saturating_sub(self.starts[row.line]);
        point(self.x_in_row(row, local), self.line_height * row_ix as f32)
    }

    /// The offset in `row` closest to `x`. Never the end of a wrapped row,
    /// which would draw the cursor at the start of the next one.
    fn offset_in_row(&self, row_ix: usize, x: Pixels, text: &str) -> usize {
        let Some(row) = self.rows.get(row_ix).copied() else {
            return text.len();
        };
        let layout = &self.lines[row.line].unwrapped_layout;
        let target = x + layout.x_for_index(row.start);
        let mut local = layout.closest_index_for_x(target).clamp(row.start, row.end);
        let base = self.starts[row.line];
        if !row.last && local == row.end {
            local = super::grapheme_before(text, base + local).saturating_sub(base);
            local = local.max(row.start);
        }
        base + local
    }

    /// The offset closest to `position`.
    pub fn offset_for_point(&self, position: Point<Pixels>, text: &str) -> usize {
        if self.rows.is_empty() {
            return 0;
        }
        let row = if position.y < px(0.) {
            0
        } else {
            ((position.y / self.line_height) as usize).min(self.rows.len() - 1)
        };
        self.offset_in_row(row, position.x, text)
    }

    /// The offset one row up (`up`) or down from `offset`, keeping the
    /// horizontal position `goal_x`. `None` on the first or last row.
    pub fn move_vertically(
        &self,
        offset: usize,
        up: bool,
        goal_x: Pixels,
        text: &str,
    ) -> Option<usize> {
        let row = self.row_for_offset(offset);
        let target = if up {
            row.checked_sub(1)?
        } else {
            (row + 1 < self.rows.len()).then_some(row + 1)?
        };
        Some(self.offset_in_row(target, goal_x, text))
    }

    /// Rectangles covering `range`, one per row it touches.
    pub fn selection_rects(&self, range: Range<usize>, text_len: usize) -> Vec<Bounds<Pixels>> {
        let mut rects = Vec::new();
        for (row_ix, row) in self.rows.iter().enumerate() {
            let base = self.starts[row.line];
            let (start, end) = (base + row.start, base + row.end);
            let from = range.start.max(start);
            let to = range.end.min(end);
            let covers_break = row.last && range.start <= end && range.end > end && end < text_len;
            if from >= to && !(covers_break && from <= end) {
                continue;
            }
            let from = from.min(end);
            let x0 = self.x_in_row(*row, from - base);
            let mut x1 = self.x_in_row(*row, to.max(from) - base);
            if covers_break {
                x1 += px(NEWLINE_WIDTH);
            }
            rects.push(Bounds::new(
                point(x0, self.line_height * row_ix as f32),
                size(x1 - x0, self.line_height),
            ));
        }
        rects
    }

    pub fn paint(&self, origin: Point<Pixels>, window: &mut Window, cx: &mut App) {
        for (index, line) in self.lines.iter().enumerate() {
            let top = origin.y + self.line_height * self.first_row[index] as f32;
            if let Err(err) = line.paint(
                point(origin.x, top),
                self.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            ) {
                tracing::warn!("painting text input failed: {err:#}");
            }
        }
    }
}

/// Byte offset of every line of `text`; one entry more than it has newlines.
fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_starts_follow_newlines() {
        assert_eq!(line_starts(""), vec![0]);
        assert_eq!(line_starts("ab"), vec![0]);
        assert_eq!(line_starts("ab\ncd\n"), vec![0, 3, 6]);
        assert_eq!(line_starts("\n\n"), vec![0, 1, 2]);
    }
}
