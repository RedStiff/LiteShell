//! Desktop icon layout across work-area changes: screen resolution, DPI, the bar's reserve
//! and the icon cell size. Pure geometry — no Win32 — so it is unit-tested here.
//!
//! The layout the user arranged is kept for the area it was arranged in; every other area
//! gets it re-laid by [`remap`]: groups of touching icons move as one block, the block's
//! place scales with the screen (a group at the left / right / bottom edge stays there,
//! one in the middle stays in the middle), and icons that would land on a taken cell go
//! to the nearest free one.

use std::collections::{HashMap, HashSet};

const EPS: f64 = 1e-6;

/// Layout area in client px plus the icon cell size used in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub cell_w: i32,
    pub cell_h: i32,
}

impl Area {
    fn cw(&self) -> i32 {
        self.cell_w.max(1)
    }

    fn ch(&self) -> i32 {
        self.cell_h.max(1)
    }

    /// Whole cells across / down (at least 1).
    pub fn dims(&self) -> (i32, i32) {
        (
            ((self.right - self.left) / self.cw()).max(1),
            ((self.bottom - self.top) / self.ch()).max(1),
        )
    }

    /// Last cell index on each axis, as the span icons can be spread over.
    fn span(&self) -> (f64, f64) {
        let (cols, rows) = self.dims();
        ((cols - 1) as f64, (rows - 1) as f64)
    }

    /// An icon's top-left kept inside the area (the whole cell stays visible).
    pub fn clamp(&self, pos: (i32, i32)) -> (i32, i32) {
        let max_x = (self.right - self.cw()).max(self.left);
        let max_y = (self.bottom - self.ch()).max(self.top);
        (pos.0.clamp(self.left, max_x), pos.1.clamp(self.top, max_y))
    }

    /// Top-left px → fractional cells from the area's origin.
    fn to_cells(&self, pos: (i32, i32)) -> (f64, f64) {
        (
            (pos.0 - self.left) as f64 / self.cw() as f64,
            (pos.1 - self.top) as f64 / self.ch() as f64,
        )
    }

    /// Fractional cells → top-left px, clamped into the area.
    fn to_px(&self, cells: (f64, f64)) -> (i32, i32) {
        self.clamp((
            self.left + (cells.0 * self.cw() as f64).round() as i32,
            self.top + (cells.1 * self.ch() as f64).round() as i32,
        ))
    }

    /// Nearest grid cell `(col, row)` for an icon's top-left.
    pub fn cell_of(&self, pos: (i32, i32)) -> (i32, i32) {
        let (cols, rows) = self.dims();
        let (fx, fy) = self.to_cells(pos);
        (
            (fx.round() as i32).clamp(0, cols - 1),
            (fy.round() as i32).clamp(0, rows - 1),
        )
    }

    pub fn cell_px(&self, cell: (i32, i32)) -> (i32, i32) {
        self.clamp((
            self.left + cell.0 * self.cw(),
            self.top + cell.1 * self.ch(),
        ))
    }
}

/// Re-lay icons arranged in `from` (top-left px, in that area) for `to`. The result keeps
/// the input order. `snap` puts every icon on a cell; without it an icon keeps its offset
/// inside the cell unless it had to move off a taken one. From an area to itself this is
/// the identity, except icons stacked on one cell are pulled apart.
pub fn remap(positions: &[(i32, i32)], from: Area, to: Area, snap: bool) -> Vec<(i32, i32)> {
    let n = positions.len();
    if n == 0 {
        return Vec::new();
    }
    let cells: Vec<(f64, f64)> = positions
        .iter()
        .map(|p| from.to_cells(from.clamp(*p)))
        .collect();
    let groups = touching_groups(&positions.iter().map(|p| from.cell_of(*p)).collect::<Vec<_>>());

    let (span0, span1) = (from.span(), to.span());
    let mut target = vec![(0.0, 0.0); n];
    for group in &groups {
        let xs: Vec<f64> = group.iter().map(|&i| cells[i].0).collect();
        let ys: Vec<f64> = group.iter().map(|&i| cells[i].1).collect();
        let xs = place_axis(&xs, span0.0, span1.0);
        let ys = place_axis(&ys, span0.1, span1.1);
        for (k, &i) in group.iter().enumerate() {
            target[i] = (xs[k], ys[k]);
        }
    }

    // Big groups keep their shape first; strays give way. Reading order inside a group.
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let mut groups = groups;
    groups.sort_by(|a, b| {
        b.len().cmp(&a.len()).then_with(|| {
            let key = |g: &Vec<usize>| g.iter().map(|&i| to.cell_of(to.to_px(target[i]))).map(|(c, r)| (r, c)).min();
            key(a).cmp(&key(b))
        })
    });
    for mut group in groups {
        group.sort_by_key(|&i| {
            let (c, r) = to.cell_of(to.to_px(target[i]));
            (r, c, i)
        });
        order.extend(group);
    }

    let mut out = vec![(0, 0); n];
    let mut taken: HashSet<(i32, i32)> = HashSet::new();
    for i in order {
        let px = to.to_px(target[i]);
        let cell = to.cell_of(px);
        if taken.insert(cell) {
            out[i] = if snap { to.cell_px(cell) } else { px };
            continue;
        }
        out[i] = match nearest_free(&to, &taken, target[i]) {
            Some(free) => {
                taken.insert(free);
                to.cell_px(free)
            }
            // Every cell taken: stacking is unavoidable.
            None => px,
        };
    }
    out
}

/// `pos` (in `cur`) → the same relative spot in `reference`; for an icon added or renamed
/// while the screen is not the one the layout belongs to.
pub fn map_back(pos: (i32, i32), cur: Area, reference: Area) -> (i32, i32) {
    let (fx, fy) = cur.to_cells(cur.clamp(pos));
    let (sc, sr) = (cur.span(), reference.span());
    let scale = |v: f64, n0: f64, n1: f64| if n0 > EPS { v * n1 / n0 } else { 0.0 };
    reference.to_px((scale(fx, sc.0, sr.0), scale(fy, sc.1, sr.1)))
}

/// Icons whose cells touch (sides or corners), transitively — the groups the user built.
fn touching_groups(cells: &[(i32, i32)]) -> Vec<Vec<usize>> {
    let n = cells.len();
    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            if (cells[i].0 - cells[j].0).abs() <= 1 && (cells[i].1 - cells[j].1).abs() <= 1 {
                let (a, b) = (find(&mut parent, i), find(&mut parent, j));
                if a != b {
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for i in 0..n {
        let root = find(&mut parent, i);
        groups.entry(root).or_default().push(i);
    }
    let mut groups: Vec<Vec<usize>> = groups.into_values().collect();
    groups.sort_by_key(|g| g[0]);
    groups
}

/// One axis of a group: the block keeps its size and moves by whole cells so its free
/// room before it scales from `n0` to `n1` (left edge stays left, right edge stays right).
/// A block longer than the new axis is squeezed proportionally instead.
fn place_axis(vals: &[f64], n0: f64, n1: f64) -> Vec<f64> {
    let lo = vals.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let len = hi - lo;
    if len <= n1 + EPS {
        let (room0, room1) = (n0 - len, (n1 - len).max(0.0));
        let new_lo = if room0 > EPS { lo * room1 / room0 } else { 0.0 };
        let new_lo = new_lo.clamp(0.0, room1);
        // Whole cells: icons on the grid stay on it, offsets inside a cell survive.
        let mut shift = (new_lo - lo).round();
        if lo + shift > room1 + EPS {
            shift -= 1.0;
        }
        if lo + shift < -EPS {
            shift += 1.0;
        }
        vals.iter().map(|v| v + shift).collect()
    } else if n0 > EPS {
        vals.iter().map(|v| (v * n1 / n0).round()).collect()
    } else {
        vals.iter().map(|_| 0.0).collect()
    }
}

/// Free cell closest to `want` (fractional cells). Ties stay in the same column (desktop
/// icons run in columns), then go to reading order.
fn nearest_free(to: &Area, taken: &HashSet<(i32, i32)>, want: (f64, f64)) -> Option<(i32, i32)> {
    let (cols, rows) = to.dims();
    let mut best: Option<(f64, f64, (i32, i32))> = None;
    for row in 0..rows {
        for col in 0..cols {
            if taken.contains(&(col, row)) {
                continue;
            }
            let dx = (col as f64 - want.0).abs();
            let d = dx.powi(2) + (row as f64 - want.1).powi(2);
            let better = match best {
                None => true,
                Some((bd, bdx, _)) => d < bd - EPS || (d < bd + EPS && dx < bdx - EPS),
            };
            if better {
                best = Some((d, dx, (col, row)));
            }
        }
    }
    best.map(|(_, _, cell)| cell)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cols` × `rows` cells of 100 × 100 px starting at (16, 16).
    fn area(cols: i32, rows: i32) -> Area {
        Area {
            left: 16,
            top: 16,
            right: 16 + cols * 100,
            bottom: 16 + rows * 100,
            cell_w: 100,
            cell_h: 100,
        }
    }

    fn at(a: &Area, cells: &[(i32, i32)]) -> Vec<(i32, i32)> {
        cells.iter().map(|c| a.cell_px(*c)).collect()
    }

    fn cells_of(a: &Area, px: &[(i32, i32)]) -> Vec<(i32, i32)> {
        px.iter().map(|p| a.cell_of(*p)).collect()
    }

    fn assert_distinct(a: &Area, px: &[(i32, i32)]) {
        let cells: HashSet<_> = cells_of(a, px).into_iter().collect();
        assert_eq!(cells.len(), px.len(), "icons share a cell: {px:?}");
    }

    #[test]
    fn same_area_is_identity() {
        let a = area(19, 10);
        let src = vec![(16, 16), (16, 116), (1716, 16), (900, 500), (437, 311)];
        assert_eq!(remap(&src, a, a, false), src);
        let grid = at(&a, &[(0, 0), (0, 1), (18, 0), (9, 5)]);
        assert_eq!(remap(&grid, a, a, true), grid);
    }

    #[test]
    fn same_area_pulls_stacked_icons_apart() {
        let a = area(19, 10);
        let src = at(&a, &[(0, 9), (0, 9), (0, 9)]);
        let out = remap(&src, a, a, true);
        assert_distinct(&a, &out);
        assert_eq!(a.cell_of(out[0]), (0, 9));
    }

    #[test]
    fn left_column_stays_put_on_smaller_screen() {
        let (big, small) = (area(19, 10), area(13, 7));
        let src = at(&big, &[(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)]);
        let out = remap(&src, big, small, true);
        assert_eq!(cells_of(&small, &out), vec![(0, 0), (0, 1), (0, 2), (0, 3), (0, 4)]);
    }

    #[test]
    fn edges_stay_edges_both_ways() {
        let (big, small) = (area(19, 10), area(13, 7));
        // Top-right corner, bottom-right corner, bottom-left corner.
        let src = at(&big, &[(18, 0), (18, 9), (0, 9)]);
        let out = remap(&src, big, small, true);
        assert_eq!(cells_of(&small, &out), vec![(12, 0), (12, 6), (0, 6)]);
        let back = remap(&out, small, big, true);
        assert_eq!(cells_of(&big, &back), vec![(18, 0), (18, 9), (0, 9)]);
    }

    #[test]
    fn group_keeps_its_shape_and_scales_its_place() {
        let (big, small) = (area(21, 11), area(11, 6));
        // A 2×2 block in the middle of the big screen.
        let src = at(&big, &[(9, 4), (10, 4), (9, 5), (10, 5)]);
        let out = remap(&src, big, small, true);
        let cells = cells_of(&small, &out);
        let (c0, r0) = cells[0];
        assert_eq!(cells, vec![(c0, r0), (c0 + 1, r0), (c0, r0 + 1), (c0 + 1, r0 + 1)]);
        // Still around the middle: free room 9 → ~4 across, 4 → ~2 down.
        assert!((4..=5).contains(&c0), "col {c0}");
        assert!((1..=2).contains(&r0), "row {r0}");
    }

    #[test]
    fn long_column_spills_without_overlap() {
        let (big, small) = (area(19, 10), area(13, 7));
        let src = at(&big, &(0..10).map(|r| (0, r)).collect::<Vec<_>>());
        let out = remap(&src, big, small, true);
        assert_distinct(&small, &out);
        // Most stay in the first column, the overflow lands right next to it.
        let cells = cells_of(&small, &out);
        assert_eq!(cells.iter().filter(|c| c.0 == 0).count(), 7);
        assert!(cells.iter().all(|c| c.0 <= 1));
    }

    #[test]
    fn full_screen_squeezed_keeps_every_icon_on_its_own_cell() {
        let (big, small) = (area(19, 10), area(13, 7));
        let cells: Vec<(i32, i32)> = (0..10).flat_map(|r| (0..9).map(move |c| (c, r))).collect();
        let src = at(&big, &cells);
        let out = remap(&src, big, small, true);
        assert_distinct(&small, &out);
        for p in &out {
            assert_eq!(small.clamp(*p), *p);
        }
    }

    #[test]
    fn free_placement_keeps_offsets_inside_cells() {
        let (big, wide) = (area(19, 10), area(25, 10));
        let src = vec![(16 + 30, 16 + 45), (16 + 130, 16 + 45)];
        let out = remap(&src, big, wide, false);
        assert_eq!(out, src);
    }

    #[test]
    fn cell_size_change_keeps_grid_place() {
        let small_icons = area(19, 10);
        let big_icons = Area {
            cell_w: 150,
            cell_h: 150,
            ..small_icons
        };
        let src = at(&small_icons, &[(0, 0), (0, 1), (18, 0)]);
        let out = remap(&src, small_icons, big_icons, true);
        let (cols, _) = big_icons.dims();
        assert_eq!(cells_of(&big_icons, &out), vec![(0, 0), (0, 1), (cols - 1, 0)]);
    }

    #[test]
    fn map_back_scales_proportionally() {
        let (big, small) = (area(19, 10), area(13, 7));
        assert_eq!(big.cell_of(map_back(small.cell_px((12, 6)), small, big)), (18, 9));
        assert_eq!(big.cell_of(map_back(small.cell_px((0, 0)), small, big)), (0, 0));
        assert_eq!(big.cell_of(map_back(small.cell_px((6, 3)), small, big)), (9, 5));
    }
}
