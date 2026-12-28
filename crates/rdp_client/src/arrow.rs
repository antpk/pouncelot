//! A plain arrow for "use your own pointer". The server draws nothing then,
//! and Pouncelot shows no pointer of its own over the picture.

use ironrdp_pdu::pointer::{LargePointerAttribute, Point16, PointerUpdateData};

/// `#` black, `.` white, anything else clear.
const SHAPE: [&str; 19] = [
    "#           ",
    "##          ",
    "#.#         ",
    "#..#        ",
    "#...#       ",
    "#....#      ",
    "#.....#     ",
    "#......#    ",
    "#.......#   ",
    "#........#  ",
    "#.........# ",
    "#......#####",
    "#...#..#    ",
    "#..##..#    ",
    "#.#  #..#   ",
    "##   #..#   ",
    "#     #..#  ",
    "      #..#  ",
    "       ##   ",
];
const WIDTH: u16 = 12;
const HEIGHT: u16 = 19;
/// Outside the range servers use, so none of their cached shapes is lost.
const CACHE_INDEX: u16 = u16::MAX;

/// The arrow's pixels as the protocol has them: BGRA, bottom row first.
pub(crate) fn pixels() -> Vec<u8> {
    SHAPE
        .iter()
        .rev()
        .flat_map(|row| row.bytes())
        .flat_map(|pixel| match pixel {
            b'#' => [0, 0, 0, 255],
            b'.' => [255; 4],
            _ => [0; 4],
        })
        .collect()
}

/// The pointer update that shows `pixels`, which come from [`pixels`].
pub(crate) fn update(pixels: &[u8]) -> PointerUpdateData<'_> {
    PointerUpdateData::Large(LargePointerAttribute {
        xor_bpp: 32,
        cache_index: CACHE_INDEX,
        hot_spot: Point16 { x: 0, y: 0 },
        width: WIDTH,
        height: HEIGHT,
        xor_mask: pixels,
        and_mask: &[],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_has_the_declared_size() {
        assert_eq!(SHAPE.len(), usize::from(HEIGHT));
        assert!(SHAPE.iter().all(|row| row.len() == usize::from(WIDTH)));
        assert_eq!(pixels().len(), usize::from(WIDTH) * usize::from(HEIGHT) * 4);
    }
}
