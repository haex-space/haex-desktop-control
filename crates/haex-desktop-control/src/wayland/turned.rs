//! Pictures of a turned screen. Some systems hand them over as the screen's hardware takes them, and tell beside them how
//! it is turned. COSMIC does so, also with the pointer's place.

use pipewire::spa::buffer::meta::MetaVideoTransformValue as Told;

/// From the picture as it came to the picture as the user sees it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Turned {
    /// The sides change places. This comes first.
    swapped: bool,
    /// Then the picture is mirrored, left and right.
    x: bool,
    /// And up and down.
    y: bool,
}

impl Turned {
    /// `None` for what no system tells today.
    pub(super) fn told(told: Told) -> Option<Self> {
        let (swapped, x, y) = match told {
            Told::NONE => (false, false, false),
            Told::ROTATED90 => (true, true, false),
            Told::ROTATED180 => (false, true, true),
            Told::ROTATED270 => (true, false, true),
            Told::FLIPPED => (false, true, false),
            Told::FLIPPED90 => (true, false, false),
            Told::FLIPPED180 => (false, false, true),
            Told::FLIPPED270 => (true, true, true),
            _ => return None,
        };
        Some(Self { swapped, x, y })
    }

    /// The other way round. COSMIC 1.12 tells the pointer's place turned like this: at 90 and 270 degrees it is upside down
    /// to the picture it belongs to.
    pub(super) fn back(self) -> Self {
        if self.swapped {
            Self {
                x: self.y,
                y: self.x,
                ..self
            }
        } else {
            self
        }
    }

    /// The size the user sees, of a picture that came with this one.
    pub(super) fn size(self, (width, height): (u32, u32)) -> (u32, u32) {
        if self.swapped {
            (height, width)
        } else {
            (width, height)
        }
    }

    /// Where the user sees a place of the picture that came, which has this size.
    pub(super) fn place(self, (x, y): (i32, i32), came: (u32, u32)) -> (i32, i32) {
        let (width, height) = self.size(came);
        let (x, y) = if self.swapped { (y, x) } else { (x, y) };
        // A place lies between two pixels: the very start is mirrored to the end, which is outside already. One that was
        // outside before stays there.
        let mirror = |at: i32, size: u32| {
            let end = size.cast_signed();
            if at == 0 { end - 1 } else { end - at }
        };
        (
            if self.x { mirror(x, width) } else { x },
            if self.y { mirror(y, height) } else { y },
        )
    }

    /// The pixels as the user sees them, of four bytes each and without gaps.
    pub(super) fn pixels(self, came: Vec<u8>, size: (u32, u32)) -> Vec<u8> {
        if self == Self::default() {
            return came;
        }
        let (width, height) = self.size(size);
        let (width, height) = (width as usize, height as usize);
        let from = came.as_chunks::<4>().0;
        let mut seen = Vec::with_capacity(came.len());
        for y in 0..height {
            let y = if self.y { height - 1 - y } else { y };
            for x in 0..width {
                let x = if self.x { width - 1 - x } else { x };
                let index = if self.swapped {
                    x * height + y
                } else {
                    y * width + x
                };
                seen.extend_from_slice(&from[index]);
            }
        }
        seen
    }
}

#[cfg(test)]
#[path = "turned_tests.rs"]
mod tests;
