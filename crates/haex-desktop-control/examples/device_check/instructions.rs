//! What the window wants from the user, as its colour and in words. They are drawn here, because a window cannot show text by itself.

/// Until the access is there.
pub(super) const BROWN: u32 = 0x60_40_10;
pub(super) const GREY: u32 = 0x1e_1e_24;
pub(super) const GREEN: u32 = 0x10_60_30;
pub(super) const BLUE: u32 = 0x10_30_80;
const WHITE: u32 = 0xff_ff_ff;

const WIDTH: usize = 5;
const HEIGHT: usize = 7;

/// Only the letters that the words need. The highest of the five bits is on the left.
const LETTERS: [(char, [u8; HEIGHT]); 19] = [
    ('A', [0x0e, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11]),
    ('C', [0x0e, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0e]),
    ('D', [0x1e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1e]),
    ('E', [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x1f]),
    ('F', [0x1f, 0x10, 0x10, 0x1e, 0x10, 0x10, 0x10]),
    ('G', [0x0e, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0f]),
    ('H', [0x11, 0x11, 0x11, 0x1f, 0x11, 0x11, 0x11]),
    ('I', [0x0e, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0e]),
    ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1f]),
    ('M', [0x11, 0x1b, 0x15, 0x15, 0x11, 0x11, 0x11]),
    ('N', [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11]),
    ('O', [0x0e, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e]),
    ('R', [0x1e, 0x11, 0x11, 0x1e, 0x14, 0x12, 0x11]),
    ('S', [0x0f, 0x10, 0x10, 0x0e, 0x01, 0x01, 0x1e]),
    ('T', [0x1f, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
    ('U', [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0e]),
    ('V', [0x11, 0x11, 0x11, 0x11, 0x11, 0x0a, 0x04]),
    ('W', [0x11, 0x11, 0x11, 0x15, 0x15, 0x1b, 0x11]),
    ('Y', [0x11, 0x11, 0x0a, 0x04, 0x04, 0x04, 0x04]),
];

fn words(colour: u32) -> [&'static str; 2] {
    match colour {
        BROWN => ["ALLOW THE ACCESS", "THEN HANDS OFF"],
        GREEN => ["MOVE THE MOUSE ONCE", "THEN LET GO"],
        BLUE => ["MOVE THE MOUSE HARD", "UNTIL THIS TURNS GREY"],
        _ => ["HANDS OFF", "DO NOT TOUCH THE MOUSE"],
    }
}

/// Fills the window. The words stay in its upper half, between the marks at the top and the one in the middle.
pub(super) fn draw(pixels: &mut [u32], width: usize, colour: u32) {
    /// So many letters fit beside each other, with some room at the sides.
    const COLUMNS: usize = 26;
    /// Of both lines and the gap between them.
    const ROWS: usize = 2 * HEIGHT + 3;
    /// Kept free above the middle, for the mark there.
    const FREE: usize = 40;
    pixels.fill(colour);
    let height = pixels.len() / width.max(1);
    let top = height / 6;
    let room = (height / 2).saturating_sub(top + FREE);
    let size = (width / (COLUMNS * (WIDTH + 1))).min(room / ROWS);
    for (number, line) in words(colour).into_iter().enumerate() {
        let left = (width - line.len() * (WIDTH + 1) * size) / 2;
        let top = top + number * (HEIGHT + 3) * size;
        for (place, letter) in line.chars().enumerate() {
            let Some((_, rows)) = LETTERS.iter().find(|(one, _)| *one == letter) else {
                continue;
            };
            let left = left + place * (WIDTH + 1) * size;
            for y in 0..HEIGHT * size {
                let start = (top + y) * width + left;
                let Some(line) = pixels.get_mut(start..start + WIDTH * size) else {
                    return;
                };
                for (x, pixel) in line.iter_mut().enumerate() {
                    if rows[y / size] >> (WIDTH - 1 - x / size) & 1 == 1 {
                        *pixel = WHITE;
                    }
                }
            }
        }
    }
}
