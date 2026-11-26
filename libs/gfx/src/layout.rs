//! Row / column layout: split a rectangle into cells of fixed or flexible size.

use alloc::vec::Vec;

use crate::Rect;

/// How much space a cell of a row / column takes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    /// Exactly this many pixels.
    Fixed(i32),
    /// A share of the space left after fixed cells.
    Flex(u32),
}

fn split(total: i32, gap: i32, sizes: &[Size]) -> Vec<i32> {
    let fixed: i32 = sizes.iter().map(|s| if let Size::Fixed(v) = s { *v } else { 0 }).sum();
    let weights: u32 = sizes.iter().map(|s| if let Size::Flex(w) = s { *w } else { 0 }).sum();
    let gaps = gap * (sizes.len() as i32 - 1).max(0);
    let free = (total - fixed - gaps).max(0);
    let mut left = free;
    let mut flex_seen = 0u32;
    sizes
        .iter()
        .map(|s| match *s {
            Size::Fixed(v) => v,
            Size::Flex(w) => {
                flex_seen += w;
                // The last flexible cell takes the rounding remainder.
                let v = if flex_seen == weights { left } else { free * w as i32 / weights.max(1) as i32 };
                left -= v;
                v
            }
        })
        .collect()
}

/// Split `r` horizontally into cells of the given sizes, `gap` pixels apart.
pub fn row(r: Rect, gap: i32, sizes: &[Size]) -> Vec<Rect> {
    let mut x = r.x;
    split(r.w, gap, sizes)
        .into_iter()
        .map(|w| {
            let c = Rect::new(x, r.y, w, r.h);
            x += w + gap;
            c
        })
        .collect()
}

/// Split `r` vertically into cells of the given sizes, `gap` pixels apart.
pub fn column(r: Rect, gap: i32, sizes: &[Size]) -> Vec<Rect> {
    let mut y = r.y;
    split(r.h, gap, sizes)
        .into_iter()
        .map(|h| {
            let c = Rect::new(r.x, y, r.w, h);
            y += h + gap;
            c
        })
        .collect()
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::Rect;

    #[test]
    fn row_and_column_split() {
        let r = Rect::new(10, 20, 300, 100);
        let cells = row(r, 10, &[Size::Fixed(50), Size::Flex(1), Size::Flex(2)]);
        assert_eq!(cells[0], Rect::new(10, 20, 50, 100));
        // 300 - 50 - 20 gaps = 230 free: 76 + 154
        assert_eq!(cells[1].w + cells[2].w, 230);
        assert_eq!(cells[2].right(), r.right());
        let rows = column(r, 0, &[Size::Flex(1), Size::Fixed(30)]);
        assert_eq!(rows[1], Rect::new(10, 90, 300, 30));
    }
}
