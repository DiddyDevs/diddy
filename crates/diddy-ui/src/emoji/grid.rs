//! The rules of the emoji and sticker boards: how sections become rows of a
//! grid, where the arrow keys lead and which section is in view.

use std::ops::Range;

/// One row of the grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// The name of the section at this index.
    Title(usize),
    /// The cells of one row, as indices into the flat list of all cells.
    Cells(Range<usize>),
}

/// The rows of sections of `lens` cells each, `columns` to a row. Without
/// `titles` the cells run on in one block per section. An empty section has
/// no rows.
pub fn rows(lens: &[usize], columns: usize, titles: bool) -> Vec<Row> {
    let columns = columns.max(1);
    let mut rows = Vec::new();
    let mut start = 0;
    for (section, len) in lens.iter().copied().enumerate() {
        let end = start + len;
        if len > 0 && titles {
            rows.push(Row::Title(section));
        }
        rows.extend(
            (start..end)
                .step_by(columns)
                .map(|from| Row::Cells(from..end.min(from + columns))),
        );
        start = end;
    }
    rows
}

/// Where an arrow key leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

/// The first arrow after a jump starts at the top of what is shown.
pub fn first_visible(rows: &[Row], top: usize) -> usize {
    rows.iter()
        .skip(top)
        .find_map(|row| match row {
            Row::Cells(cells) => Some(cells.start),
            Row::Title(_) => None,
        })
        .unwrap_or(0)
}

/// The row that holds `cell`.
pub fn row_of(rows: &[Row], cell: usize) -> Option<usize> {
    rows.iter()
        .position(|row| matches!(row, Row::Cells(cells) if cells.contains(&cell)))
}

/// The cell an arrow key leads to from `cell`. Left and Right walk on through
/// all cells; Up and Down keep the column, or take the last cell of a shorter
/// row. At an edge the cell stays.
pub fn step(rows: &[Row], cell: usize, direction: Direction) -> usize {
    let cells = rows.iter().filter_map(|row| match row {
        Row::Cells(cells) => Some(cells.end),
        Row::Title(_) => None,
    });
    let count = cells.max().unwrap_or(0);
    let Some(row) = row_of(rows, cell) else {
        return 0;
    };
    let Row::Cells(current) = &rows[row] else {
        return cell;
    };
    let column = cell - current.start;
    let in_column = |other: &Row| match other {
        Row::Cells(cells) => Some((cells.start + column).min(cells.end - 1)),
        Row::Title(_) => None,
    };
    match direction {
        Direction::Left => cell.saturating_sub(1),
        Direction::Right => (cell + 1).min(count.saturating_sub(1)),
        Direction::Up => rows[..row].iter().rev().find_map(in_column).unwrap_or(cell),
        Direction::Down => rows[row + 1..].iter().find_map(in_column).unwrap_or(cell),
    }
}

/// The row with the title of `section`.
pub fn title_row(rows: &[Row], section: usize) -> Option<usize> {
    rows.iter().position(|row| *row == Row::Title(section))
}

/// The section `row` belongs to: that of the last title at or above it.
fn section_at(rows: &[Row], row: usize) -> Option<usize> {
    rows.iter()
        .take(row.saturating_add(1))
        .rev()
        .find_map(|row| match row {
            Row::Title(section) => Some(*section),
            Row::Cells(_) => None,
        })
}

/// The section to mark in the row of category buttons: the one at the top of
/// the list. A section near the end cannot be scrolled to the top, so the
/// `jumped` one keeps the mark while the end of the list is shown.
pub fn shown_section(
    rows: &[Row],
    top: usize,
    at_end: bool,
    jumped: Option<usize>,
) -> Option<usize> {
    if at_end
        && let Some(jumped) = jumped
        && title_row(rows, jumped).is_some_and(|row| row >= top)
    {
        return Some(jumped);
    }
    section_at(rows, top)
}

/// How high the list of a board may be, so that the board still fits above the
/// composer of a low window: `most` at 100 % text, scaled with the text size.
pub fn list_height(window: f32, scale: f32, most: f32) -> f32 {
    // What the board and the window show besides the list.
    let around = 170. + 160. * scale;
    (window - around).clamp(4. * 36. * scale, most * scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrows_after_a_jump_start_in_the_pack_on_screen() {
        let rows = rows(&[10, 5], 5, true);
        let top = title_row(&rows, 1).unwrap();
        assert_eq!(first_visible(&rows, top), 10);
    }

    #[test]
    fn sections_break_into_rows_under_their_titles() {
        assert_eq!(
            rows(&[5, 0, 2], 3, true),
            [
                Row::Title(0),
                Row::Cells(0..3),
                Row::Cells(3..5),
                Row::Title(2),
                Row::Cells(5..7),
            ]
        );
        assert_eq!(rows(&[4], 3, false), [Row::Cells(0..3), Row::Cells(3..4)]);
        assert!(rows(&[0, 0], 9, true).is_empty());
    }

    #[test]
    fn arrows_walk_the_grid_across_sections() {
        let rows = rows(&[5, 4], 3, true);
        use Direction::*;
        assert_eq!(step(&rows, 0, Left), 0);
        assert_eq!(step(&rows, 2, Right), 3);
        assert_eq!(step(&rows, 8, Right), 8);
        assert_eq!(step(&rows, 1, Up), 1);
        assert_eq!(step(&rows, 1, Down), 4);
        // A shorter row gives its last cell.
        assert_eq!(step(&rows, 2, Down), 4);
        // Over the title of the next section, same column.
        assert_eq!(step(&rows, 3, Down), 5);
        assert_eq!(step(&rows, 6, Up), 4);
        assert_eq!(step(&rows, 8, Down), 8);
        assert_eq!(step(&[], 3, Down), 0);
    }

    #[test]
    fn the_mark_follows_the_top_of_the_list() {
        let rows = rows(&[6, 6, 1], 3, true);
        // Title, two rows, title, two rows, title, one row.
        assert_eq!(shown_section(&rows, 0, false, None), Some(0));
        assert_eq!(shown_section(&rows, 2, false, None), Some(0));
        assert_eq!(shown_section(&rows, 3, false, Some(2)), Some(1));
        // The last section cannot reach the top.
        assert_eq!(shown_section(&rows, 3, true, Some(2)), Some(2));
        // Scrolled past the jumped section: the top counts again.
        assert_eq!(shown_section(&rows, 6, true, Some(0)), Some(2));
        assert_eq!(title_row(&rows, 1), Some(3));
        assert_eq!(shown_section(&[], 0, false, None), None);
    }

    #[test]
    fn the_list_shrinks_with_a_low_window() {
        assert_eq!(list_height(1000., 1., 320.), 320.);
        assert_eq!(list_height(540., 1., 320.), 210.);
        // Never less than four rows.
        assert_eq!(list_height(300., 1., 320.), 144.);
        assert_eq!(list_height(2000., 1.5, 320.), 480.);
    }
}
