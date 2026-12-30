//! Moving the selection between tiles by screen position.

use super::grid_rect::GridRect;

/// Direction of a selection move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialDir {
    /// Towards smaller x.
    Left,
    /// Towards larger x.
    Right,
    /// Towards smaller y.
    Up,
    /// Towards larger y.
    Down,
}

/// Row of the middle of `rect`.
fn centre_y(rect: GridRect) -> u32 {
    rect.y.saturating_add(u32::from(rect.height) / 2)
}

/// Index of the nearest tile from `current` in direction `dir`, if any.
///
/// Vertical moves pick the closest row, then the closest horizontal centre; horizontal moves
/// only consider tiles overlapping the current row.
pub fn move_spatial(rects: &[GridRect], current: usize, dir: SpatialDir) -> Option<usize> {
    let cur = *rects.get(current)?;
    if cur.width == 0 || cur.height == 0 {
        return None;
    }
    let cur_cx = i32::from(cur.x) + i32::from(cur.width) / 2;
    let cur_cy = centre_y(cur);

    match dir {
        SpatialDir::Up => rects
            .iter()
            .enumerate()
            .filter(|&(i, r)| i != current && r.width > 0 && r.bottom() <= cur.y)
            .min_by_key(|&(_, r)| {
                let dy = cur.y - r.bottom();
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                (dy, (r_cx - cur_cx).abs())
            })
            .map(|(i, _)| i),
        SpatialDir::Down => rects
            .iter()
            .enumerate()
            .filter(|&(i, r)| i != current && r.width > 0 && r.y >= cur.bottom())
            .min_by_key(|&(_, r)| {
                let dy = r.y - cur.bottom();
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                (dy, (r_cx - cur_cx).abs())
            })
            .map(|(i, _)| i),
        SpatialDir::Left => rects
            .iter()
            .enumerate()
            .filter(|&(i, r)| {
                if i == current || r.width == 0 {
                    return false;
                }
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                let overlaps_y = r.y < cur.bottom() && cur.y < r.bottom();
                overlaps_y && r_cx < cur_cx
            })
            .min_by_key(|&(_, r)| {
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                ((cur_cx - r_cx).abs(), centre_y(*r).abs_diff(cur_cy))
            })
            .map(|(i, _)| i),
        SpatialDir::Right => rects
            .iter()
            .enumerate()
            .filter(|&(i, r)| {
                if i == current || r.width == 0 {
                    return false;
                }
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                let overlaps_y = r.y < cur.bottom() && cur.y < r.bottom();
                overlaps_y && r_cx > cur_cx
            })
            .min_by_key(|&(_, r)| {
                let r_cx = i32::from(r.x) + i32::from(r.width) / 2;
                ((r_cx - cur_cx).abs(), centre_y(*r).abs_diff(cur_cy))
            })
            .map(|(i, _)| i),
    }
}

/// Index of the farthest tile at most `page` rows below `current` (above it unless `down`), or
/// else of the nearest one farther away. Prefers tiles in the same column.
pub fn move_page(rects: &[GridRect], current: usize, down: bool, page: u16) -> Option<usize> {
    let cur = *rects.get(current)?;
    let center = |r: &GridRect| i32::from(r.x) + i32::from(r.width) / 2;
    let right = |r: &GridRect| r.x.saturating_add(r.width);
    let page = u32::from(page);
    rects
        .iter()
        .enumerate()
        .filter(|(_, r)| r.width > 0 && if down { r.y > cur.y } else { r.y < cur.y })
        .min_by_key(|(_, r)| {
            let same_column = r.x < right(&cur) && cur.x < right(r);
            let distance = r.y.abs_diff(cur.y);
            (
                !same_column,
                distance > page,
                distance.abs_diff(page),
                (center(r) - center(&cur)).abs(),
            )
        })
        .map(|(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    /// A 2x2 grid of 20x8 tiles.
    fn grid() -> Vec<GridRect> {
        vec![
            GridRect::new(0, 0, 20, 8),
            GridRect::new(20, 0, 20, 8),
            GridRect::new(0, 8, 20, 8),
            GridRect::new(20, 8, 20, 8),
        ]
    }

    #[rstest]
    #[case::right(0, SpatialDir::Right, Some(1))]
    #[case::left(1, SpatialDir::Left, Some(0))]
    #[case::down(0, SpatialDir::Down, Some(2))]
    #[case::up(2, SpatialDir::Up, Some(0))]
    #[case::diagonal_neighbour_is_not_left(3, SpatialDir::Left, Some(2))]
    #[case::left_edge(0, SpatialDir::Left, None)]
    #[case::top_edge(0, SpatialDir::Up, None)]
    #[case::bottom_edge(3, SpatialDir::Down, None)]
    #[case::unknown_index(99, SpatialDir::Right, None)]
    fn move_spatial_on_two_by_two_grid(
        #[case] from: usize,
        #[case] dir: SpatialDir,
        #[case] expected: Option<usize>,
    ) {
        assert_eq!(move_spatial(&grid(), from, dir), expected);
    }

    #[test]
    fn empty_current_rect_cannot_move() {
        assert_eq!(
            move_spatial(&[GridRect::default()], 0, SpatialDir::Down),
            None
        );
    }

    #[test]
    fn down_prefers_the_horizontally_closest_tile() {
        let rects = vec![
            GridRect::new(30, 0, 20, 8),
            GridRect::new(0, 8, 20, 8),
            GridRect::new(35, 8, 20, 8),
        ];
        assert_eq!(move_spatial(&rects, 0, SpatialDir::Down), Some(2));
    }

    /// Three columns of 8-row tiles, with two tiles on the last of five rows.
    #[rstest]
    #[case::down_two_rows(1, true, 16, Some(7))]
    #[case::down_whole_rows_only(1, true, 23, Some(7))]
    #[case::down_at_least_one_row(1, true, 0, Some(4))]
    #[case::down_to_the_end(4, true, 100, Some(13))]
    #[case::down_leaves_a_short_column(11, true, 16, Some(13))]
    #[case::down_at_the_end(13, true, 16, None)]
    #[case::up_two_rows(13, false, 16, Some(7))]
    #[case::up_to_the_start(5, false, 100, Some(2))]
    #[case::up_at_the_start(2, false, 16, None)]
    #[case::unknown_index(99, true, 16, None)]
    fn move_page_keeps_the_column(
        #[case] from: usize,
        #[case] down: bool,
        #[case] page: u16,
        #[case] expected: Option<usize>,
    ) {
        let rects: Vec<GridRect> = (0..14)
            .map(|i| GridRect::new(20 * (i % 3), 8 * u32::from(i / 3), 20, 8))
            .collect();
        assert_eq!(move_page(&rects, from, down, page), expected);
    }
}
