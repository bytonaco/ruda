//! How watched Shares are laid out on the stage.

/// Tiles per row for `count` tiles: a near-square grid, rows first.
pub fn grid_rows(count: usize) -> Vec<usize> {
    if count == 0 {
        return Vec::new();
    }
    let mut columns = 1;
    while columns * columns < count {
        columns += 1;
    }
    let mut rows = vec![columns; count / columns];
    if !count.is_multiple_of(columns) {
        rows.push(count % columns);
    }
    rows
}
