//! Where things go in the call view: the grid of tiles, the large tile with
//! its strip, and which buttons the control bar has room for. All in pixels.

/// Space between two tiles.
pub const GAP: f32 = 8.;
/// Tiles are not made narrower than this: the grid scrolls instead.
const MIN_TILE_WIDTH: f32 = 176.;
/// The shape of a tile lies between these (width / height).
const NARROWEST: f32 = 1.;
const WIDEST: f32 = 16. / 9.;

/// A grid of equal tiles, its rows centred in the area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub columns: usize,
    pub tile: (f32, f32),
    /// The tiles are higher than the area together.
    pub scrolls: bool,
}

/// The largest tile of an allowed shape that fits into a cell.
fn fit(width: f32, height: f32) -> (f32, f32) {
    let (width, height) = (width.max(1.), height.max(1.));
    (width.min(height * WIDEST), height.min(width / NARROWEST))
}

fn cell(space: f32, count: usize) -> f32 {
    (space - GAP * (count as f32 - 1.)) / count as f32
}

/// The number of columns that gives `count` tiles the most room in an area
/// of `width` by `height`.
pub fn grid(count: usize, width: f32, height: f32) -> Grid {
    let count = count.max(1);
    let (width, height) = (width.max(1.), height.max(1.));
    let most = (((width + GAP) / (MIN_TILE_WIDTH + GAP)) as usize).clamp(1, count);
    let mut best: Option<(f32, Grid)> = None;
    for columns in 1..=most {
        let tile = fit(cell(width, columns), cell(height, count.div_ceil(columns)));
        // One tile may be as small as its area is; several stay readable.
        if tile.0 < MIN_TILE_WIDTH && count > 1 {
            continue;
        }
        let size = tile.0 * tile.1;
        // A little more is not worth another column.
        if best.is_none_or(|(area, _)| size > area * 1.02) {
            let grid = Grid {
                columns,
                tile: (tile.0.floor(), tile.1.floor()),
                scrolls: false,
            };
            best = Some((size, grid));
        }
    }
    best.map_or_else(
        || {
            let width = cell(width, most);
            Grid {
                columns: most,
                tile: (width.floor(), (width / WIDEST).floor()),
                scrolls: true,
            }
        },
        |(_, grid)| grid,
    )
}

/// The side of the large tile the others line up on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Below,
    Right,
}

/// The strip of small tiles beside the large one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Strip {
    pub side: Side,
    pub tile: (f32, f32),
}

/// The size of a 16:9 picture shown whole in an area.
fn picture(width: f32, height: f32) -> f32 {
    let width = width.min(height * WIDEST).max(0.);
    width * width / WIDEST
}

/// Puts the strip where it leaves the large picture more room.
pub fn strip(width: f32, height: f32) -> Strip {
    let tile_height = (height * 0.2).clamp(84., 132.).floor();
    let tile_width = (width * 0.18).clamp(148., 232.).floor();
    let below = picture(width, height - tile_height - GAP);
    let right = picture(width - tile_width - GAP, height);
    if right > below {
        Strip {
            side: Side::Right,
            tile: (tile_width, (tile_width / WIDEST).floor()),
        }
    } else {
        Strip {
            side: Side::Below,
            tile: ((tile_height * WIDEST).floor(), tile_height),
        }
    }
}

/// How much a tile shows, by its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TileLook {
    pub avatar: f32,
    /// Small text and buttons.
    pub small: bool,
}

pub fn tile_look(width: f32, height: f32) -> TileLook {
    TileLook {
        avatar: (width.min(height) * 0.42).clamp(32., 144.).floor(),
        small: width < 260. || height < 150.,
    }
}

/// The buttons of the bar that can move into its "More" menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BarItem {
    Sound,
    Share,
    Reactions,
    Activities,
    Chat,
}

/// The bar gives them up in this order.
const FIRST_TO_GO: [BarItem; 5] = [
    BarItem::Activities,
    BarItem::Chat,
    BarItem::Reactions,
    BarItem::Sound,
    BarItem::Share,
];

pub const BUTTON: f32 = 44.;
pub const CHEVRON: f32 = 24.;
/// The round buttons of a phone.
pub const PHONE_BUTTON: f32 = 60.;
/// Beside them, and the most they spread over.
pub const PHONE_BAR_MARGIN: f32 = 20.;
pub const PHONE_BAR_MOST: f32 = 420.;
/// Between two buttons.
pub const BAR_GAP: f32 = 8.;
/// Around the bar's buttons, its border included.
pub const BAR_PADDING: f32 = 9.;

/// What the control bar shows.
#[derive(Clone, Debug, PartialEq)]
pub struct BarLayout {
    pub button_size: f32,
    /// Phones omit the device chevrons even when the sound button is visible.
    pub speakers_in_more: bool,
    /// The word on the red button.
    pub leave_label: bool,
    /// These are rows of the "More" menu instead.
    pub in_more: Vec<BarItem>,
}

impl BarLayout {
    pub fn shows(&self, item: BarItem) -> bool {
        !self.in_more.contains(&item)
    }

    /// `label` is the width the word on the red button takes.
    fn width(&self, label: f32) -> f32 {
        let split = BUTTON + CHEVRON;
        // Microphone, camera and "More", then the red button.
        let mut parts = vec![split, split, BUTTON, 1., BUTTON];
        for item in FIRST_TO_GO {
            if self.shows(item) {
                parts.push(match item {
                    BarItem::Sound | BarItem::Share => split,
                    _ => BUTTON,
                });
            }
        }
        if self.leave_label {
            parts.push(label - BAR_GAP);
        }
        parts.iter().sum::<f32>() + BAR_GAP * (parts.len() as f32 - 1.) + 2. * BAR_PADDING
    }
}

/// What fits into a bar of at most `width`. Depends on nothing that changes
/// during a call, so that no button moves under the pointer.
pub fn bar_layout(width: f32, label: f32) -> BarLayout {
    let mut bar = BarLayout {
        button_size: BUTTON,
        speakers_in_more: false,
        leave_label: true,
        in_more: Vec::new(),
    };
    if bar.width(label) <= width {
        return bar;
    }
    bar.leave_label = false;
    for item in FIRST_TO_GO {
        if bar.width(label) <= width {
            break;
        }
        bar.in_more.push(item);
    }
    bar.speakers_in_more = !bar.shows(BarItem::Sound);
    bar
}

/// A phone has room for what one needs without looking; the rest is in the "More" menu.
pub fn phone_bar_layout(width: f32) -> BarLayout {
    // Microphone, sound, camera, More and leave.
    let available = width - 2. * PHONE_BAR_MARGIN - 4. * BAR_GAP;
    BarLayout {
        button_size: (available / 5.)
            .floor()
            .clamp(crate::phone_model::TOUCH_TARGET, PHONE_BUTTON),
        speakers_in_more: true,
        leave_label: false,
        in_more: vec![
            BarItem::Activities,
            BarItem::Chat,
            BarItem::Reactions,
            BarItem::Share,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREAS: [(f32, f32); 6] = [
        (560., 420.),
        (690., 480.),
        (900., 620.),
        (1500., 800.),
        (400., 700.),
        (1900., 500.),
    ];

    #[test]
    fn a_few_people_fill_the_stage() {
        assert_eq!(grid(1, 900., 620.).columns, 1);
        assert_eq!(grid(2, 900., 620.).columns, 2);
        assert_eq!(grid(2, 400., 700.).columns, 1, "stacked in a tall window");
        assert_eq!(grid(3, 900., 620.).columns, 2);
        assert_eq!(grid(4, 900., 620.).columns, 2);
        assert_eq!(grid(6, 900., 620.).columns, 3);
        assert_eq!(grid(9, 900., 620.).columns, 3);
        assert_eq!(grid(3, 1900., 500.).columns, 3);
    }

    #[test]
    fn tiles_fit_the_area_and_keep_their_shape() {
        for (width, height) in AREAS {
            for count in 1..=60 {
                let grid = grid(count, width, height);
                let (w, h) = grid.tile;
                let label = format!("{count} in {width}x{height}: {grid:?}");
                let columns = grid.columns as f32;
                let rows = count.div_ceil(grid.columns) as f32;
                assert!(
                    w * columns + GAP * (columns - 1.) <= width + 0.01,
                    "{label}"
                );
                let high = h * rows + GAP * (rows - 1.);
                assert!(grid.scrolls || high <= height + 0.01, "{label}");
                assert!((0.97..=1.81).contains(&(w / h)), "{label}");
                assert!(count == 1 || w >= MIN_TILE_WIDTH - 1., "{label}");
            }
        }
    }

    #[test]
    fn more_people_never_get_larger_tiles() {
        for (width, height) in AREAS {
            let mut last = f32::INFINITY;
            for count in 1..=60 {
                let grid = grid(count, width, height);
                if grid.scrolls {
                    break;
                }
                let (w, h) = grid.tile;
                assert!(w * h <= last * 1.03, "{count} in {width}x{height}");
                last = w * h;
            }
        }
    }

    #[test]
    fn a_crowd_scrolls_instead_of_shrinking() {
        assert!(!grid(9, 690., 480.).scrolls);
        let crowd = grid(40, 690., 480.);
        assert!(crowd.scrolls);
        assert_eq!(crowd.columns, 3);
    }

    #[test]
    fn a_stage_without_size_still_has_a_grid() {
        for (width, height) in [(0., 0.), (-5., 300.), (10., 10.)] {
            for count in [0, 1, 7] {
                let grid = grid(count, width, height);
                assert!(grid.columns >= 1 && grid.tile.0 >= 0. && grid.tile.1 >= 0.);
            }
        }
    }

    #[test]
    fn the_strip_goes_where_the_picture_stays_larger() {
        assert_eq!(strip(1500., 700.).side, Side::Right);
        assert_eq!(strip(690., 520.).side, Side::Below);
        for (width, height) in AREAS {
            let (w, h) = strip(width, height).tile;
            assert!((1.6..1.9).contains(&(w / h)));
        }
    }

    #[test]
    fn avatars_follow_the_tile() {
        assert_eq!(tile_look(1100., 620.).avatar, 144.);
        assert!(!tile_look(1100., 620.).small);
        let strip = tile_look(150., 84.);
        assert!(strip.small && strip.avatar < 40.);
    }

    #[test]
    fn the_bar_fits_the_narrowest_phone() {
        for width in [320., 360., 375., 430.] {
            let bar = phone_bar_layout(width);
            let shown = FIRST_TO_GO.iter().filter(|item| bar.shows(**item)).count() + 4;
            let needed = shown as f32 * (bar.button_size + BAR_GAP) - BAR_GAP;
            assert!(needed <= (width - 2. * PHONE_BAR_MARGIN).min(PHONE_BAR_MOST));
            assert!(bar.button_size >= crate::phone_model::TOUCH_TARGET);
        }
        assert_eq!(phone_bar_layout(375.).button_size, PHONE_BUTTON);
    }

    #[test]
    fn more_offers_speakers_only_without_a_sound_chevron() {
        let phone = phone_bar_layout(320.);
        assert!(phone.shows(BarItem::Sound));
        assert!(phone.speakers_in_more);
        for width in [320., 500., 1000.] {
            let desktop = bar_layout(width, 80.);
            assert_eq!(desktop.speakers_in_more, !desktop.shows(BarItem::Sound));
        }
    }

    #[test]
    fn a_wide_bar_shows_everything() {
        let bar = bar_layout(900., 60.);
        assert!(bar.leave_label && bar.in_more.is_empty());
    }

    #[test]
    fn the_bar_fits_a_window_of_900() {
        // The space rail, the room list and the padding around the bar.
        let width = 900. - 66. - 224. - 32.;
        let bar = bar_layout(width, 60.);
        assert!(bar.width(60.) <= width);
        assert!(bar.shows(BarItem::Sound) && bar.shows(BarItem::Share));
        assert!(!bar.leave_label);
    }

    #[test]
    fn a_narrower_bar_only_loses_buttons() {
        let mut last = usize::MAX;
        for width in 200..1000 {
            let bar = bar_layout(width as f32, 60.);
            assert!(bar.in_more.len() <= last);
            assert!(bar.width(60.) <= width as f32 || bar.in_more.len() == FIRST_TO_GO.len());
            last = bar.in_more.len();
        }
        assert_eq!(last, 0);
    }
}
