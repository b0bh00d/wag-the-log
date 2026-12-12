//! Pure window-layout computation (no terminal I/O, so it is unit-testable).

use ratatui::layout::Rect;

/// Split `total` cells into `parts` contiguous spans whose sizes differ by at
/// most one. Returns `(offset, length)` pairs.
fn split(total: u16, parts: usize) -> Vec<(u16, u16)> {
    let parts = parts.max(1);
    let base = total as usize / parts;
    let extra = total as usize % parts;
    let mut out = Vec::with_capacity(parts);
    let mut offset = 0usize;
    for i in 0..parts {
        let len = base + usize::from(i < extra);
        out.push((offset as u16, len as u16));
        offset += len;
    }
    out
}

/// Target width:height ratio of a window, measured in terminal cells. Cells are
/// about twice as tall as wide, so 2.0 would look square; log lines are long, so
/// we deliberately favour much wider-than-tall windows (fewer columns).
const TARGET_ASPECT: f64 = 8.0;

/// Rows are never squeezed below this height (border + a few lines of text)
/// unless the area is too small to avoid it; extra columns are added instead.
const MIN_ROW_HEIGHT: u16 = 5;

/// Tile `n` windows into `area` as a grid that uses all of the space.
///
/// The column count is chosen so each window is roughly [`TARGET_ASPECT`]
/// cells wide per cell tall, which favours horizontal (wide) windows. Windows
/// are spread evenly over the rows, and each row is stretched to the full
/// width, so a partially filled last row never leaves empty space.
pub fn grid(n: usize, area: Rect) -> Vec<Rect> {
    if n == 0 {
        return Vec::new();
    }
    let w = f64::from(area.width.max(1));
    let h = f64::from(area.height.max(1));
    let mut cols = ((n as f64 * w / (h * TARGET_ASPECT)).sqrt().round() as usize).clamp(1, n);
    // Don't let rows get too short: trade width for height if we must.
    while cols < n && n.div_ceil(cols) * usize::from(MIN_ROW_HEIGHT) > usize::from(area.height) {
        cols += 1;
    }
    let rows = n.div_ceil(cols);

    let base = n / rows;
    let extra = n % rows;

    let mut rects = Vec::with_capacity(n);
    for (r, (y, height)) in split(area.height, rows).into_iter().enumerate() {
        let in_row = base + usize::from(r < extra);
        for (x, width) in split(area.width, in_row) {
            rects.push(Rect::new(area.x + x, area.y + y, width, height));
        }
    }
    rects
}

/// Compute one rectangle per window (in input order).
///
/// With no focused window everything is tiled with [`grid`]. A focused window
/// takes the full width of the top half of the area; the remaining windows are
/// tiled in the bottom half.
pub fn compute(n: usize, area: Rect, focused: Option<usize>) -> Vec<Rect> {
    let Some(f) = focused.filter(|&f| f < n) else {
        return grid(n, area);
    };
    if n == 1 {
        return vec![area];
    }

    let top_h = area.height / 2;
    let top = Rect::new(area.x, area.y, area.width, top_h);
    let bottom = Rect::new(area.x, area.y + top_h, area.width, area.height - top_h);

    let mut others = grid(n - 1, bottom).into_iter();
    (0..n)
        .map(|i| {
            if i == f {
                top
            } else {
                others.next().expect("grid returned n-1 rects")
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u16, u16); 5] = [(80, 24), (200, 50), (40, 10), (120, 12), (30, 60)];

    /// Every cell of `area` is covered by exactly one rect.
    fn assert_exact_cover(rects: &[Rect], area: Rect) {
        let mut seen = vec![0u8; area.width as usize * area.height as usize];
        for r in rects {
            assert!(r.x >= area.x && r.y >= area.y, "{r:?} outside {area:?}");
            assert!(
                r.right() <= area.right() && r.bottom() <= area.bottom(),
                "{r:?} outside {area:?}"
            );
            for y in r.y..r.bottom() {
                for x in r.x..r.right() {
                    seen[(y - area.y) as usize * area.width as usize + (x - area.x) as usize] += 1;
                }
            }
        }
        assert!(
            seen.iter().all(|&c| c == 1),
            "gaps or overlaps in {rects:?}"
        );
    }

    #[test]
    fn grid_covers_area_exactly() {
        for (w, h) in SIZES {
            let area = Rect::new(0, 0, w, h);
            for n in 1..=12 {
                let rects = grid(n, area);
                assert_eq!(rects.len(), n);
                assert_exact_cover(&rects, area);
            }
        }
    }

    #[test]
    fn grid_respects_offset() {
        let area = Rect::new(3, 5, 77, 19);
        for n in 1..=9 {
            assert_exact_cover(&grid(n, area), area);
        }
    }

    #[test]
    fn focused_takes_top_half_full_width() {
        for (w, h) in SIZES {
            let area = Rect::new(0, 0, w, h);
            for n in 2..=12 {
                for f in 0..n {
                    let rects = compute(n, area, Some(f));
                    assert_eq!(rects.len(), n);
                    assert_eq!(rects[f], Rect::new(0, 0, w, h / 2));
                    assert_exact_cover(&rects, area);
                }
            }
        }
    }

    #[test]
    fn single_window_fills_screen() {
        let area = Rect::new(0, 0, 80, 24);
        assert_eq!(compute(1, area, None), vec![area]);
        assert_eq!(compute(1, area, Some(0)), vec![area]);
    }

    #[test]
    fn unfocused_matches_grid_and_bad_focus_is_ignored() {
        let area = Rect::new(0, 0, 100, 30);
        assert_eq!(compute(5, area, None), grid(5, area));
        assert_eq!(compute(5, area, Some(9)), grid(5, area));
    }

    #[test]
    fn empty_input() {
        assert!(compute(0, Rect::new(0, 0, 80, 24), None).is_empty());
    }
}

#[cfg(test)]
mod shape_tests {
    use super::*;

    #[test]
    fn favours_wide_windows() {
        let area = Rect::new(0, 0, 100, 30);
        // 5 files: at most 2 columns, so every window is wider than 2x its height.
        for r in grid(5, area) {
            assert!(r.width >= 2 * r.height, "{r:?} not wide enough");
        }
        // 2 and 3 files stack vertically as full-width rows.
        for n in 2..=3 {
            assert!(grid(n, area).iter().all(|r| r.width == 100), "n={n}");
        }
    }

    #[test]
    fn many_files_keep_readable_rows() {
        let rects = grid(20, Rect::new(0, 0, 80, 24));
        assert!(rects.iter().all(|r| r.height >= 4), "{rects:?}");
    }
}
