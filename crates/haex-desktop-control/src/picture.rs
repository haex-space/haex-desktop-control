//! Pictures: cut out, made smaller, compared.

use std::collections::HashSet;
use std::fmt;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::error::Error;
use crate::types::{Picture, PictureId, Point, Position, Region, ScreenId};

/// Half the side of the square that is compared before something is done at its middle.
const REACH: u32 = 32;
/// A pixel counts as different when a colour differs by more than this, so that smoothing and noise do not.
const COLOUR_TOLERANCE: u8 = 40;
/// The place looks different when more than one pixel in this many does: another short word on a button is noticed, a
/// blinking text cursor is not.
const ONE_IN: usize = 50;

static NEXT: AtomicU64 = AtomicU64::new(1);

/// The pixels of a screen. Its `Debug` shows only the size.
#[derive(Clone)]
pub struct Frame {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    pointer: HashSet<(u32, u32)>,
}

/// Two are the same when they show the same, wherever the pointer is.
impl PartialEq for Frame {
    fn eq(&self, other: &Self) -> bool {
        (self.width, self.height) == (other.width, other.height) && self.rgba == other.rgba
    }
}

impl Eq for Frame {}

impl fmt::Debug for Frame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Frame({} x {})", self.width, self.height)
    }
}

impl Frame {
    /// Pixels as red, green, blue and alpha, row by row from the top.
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, Error> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4));
        if rgba.is_empty() || expected != Some(rgba.len()) {
            return Err(Error::system(format!(
                "a picture of {width} x {height} with {} bytes",
                rgba.len()
            )));
        }
        Ok(Self {
            width,
            height,
            rgba,
            pointer: HashSet::new(),
        })
    }

    /// The pixels where the pointer is. A picture should not show it, but some systems paint it in all the same, and then
    /// the place under it must not count as changed.
    pub fn with_pointer(mut self, pixels: impl IntoIterator<Item = (u32, u32)>) -> Self {
        self.pointer = pixels.into_iter().collect();
        self
    }

    fn whole(&self) -> Region {
        Region {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }

    fn row(&self, region: Region, row: u32) -> &[u8] {
        let start = ((region.y + row) as usize * self.width as usize + region.x as usize) * 4;
        &self.rgba[start..start + region.width as usize * 4]
    }

    pub(crate) fn cut(&self, region: Option<Region>) -> Result<(Region, Self), Error> {
        let region = region.unwrap_or_else(|| self.whole());
        let fits = |start: u32, size: u32, all: u32| {
            size > 0 && start.checked_add(size).is_some_and(|end| end <= all)
        };
        if !fits(region.x, region.width, self.width) || !fits(region.y, region.height, self.height)
        {
            return Err(Error::InvalidStep {
                what: format!(
                    "the region does not lie on the screen of {} x {}",
                    self.width, self.height
                ),
            });
        }
        let rgba = (0..region.height)
            .flat_map(|row| self.row(region, row))
            .copied()
            .collect();
        let pointer = self.pointer.iter();
        let pointer = pointer
            .filter_map(|(x, y)| Some((x.checked_sub(region.x)?, y.checked_sub(region.y)?)))
            .filter(|(x, y)| *x < region.width && *y < region.height)
            .collect();
        Ok((
            region,
            Self {
                width: region.width,
                height: region.height,
                rgba,
                pointer,
            },
        ))
    }

    /// Makes it smaller until it fits, each pixel the average of those it replaces. Never larger.
    fn fit(&self, fit: Option<(u32, u32)>) -> Self {
        let (most_wide, most_high) = fit.unwrap_or((self.width, self.height));
        let scale = (f64::from(most_wide.max(1)) / f64::from(self.width))
            .min(f64::from(most_high.max(1)) / f64::from(self.height));
        if scale >= 1.0 {
            return self.clone();
        }
        let width = ((f64::from(self.width) * scale) as u32).max(1);
        let height = ((f64::from(self.height) * scale) as u32).max(1);
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for y in 0..height {
            let rows = shown_by(y, height, self.height);
            for x in 0..width {
                let columns = shown_by(x, width, self.width);
                let count = (rows.len() * columns.len()) as u64;
                let mut sums = [0u64; 4];
                for row in rows.clone() {
                    let start = row * self.width as usize;
                    let pixels = &self.rgba[(start + columns.start) * 4..(start + columns.end) * 4];
                    for pixel in pixels.as_chunks::<4>().0 {
                        for (sum, value) in sums.iter_mut().zip(pixel) {
                            *sum += u64::from(*value);
                        }
                    }
                }
                rgba.extend(sums.map(|sum| (sum / count) as u8));
            }
        }
        Self {
            width,
            height,
            rgba,
            // What is compared is never made smaller.
            pointer: HashSet::new(),
        }
    }
}

/// The pixels of the screen, along one side, that a pixel of a smaller picture shows.
fn shown_by(index: u32, small: u32, large: u32) -> Range<usize> {
    let at = |index: u32| (u64::from(index) * u64::from(large) / u64::from(small)) as usize;
    at(index)..at(index + 1)
}

/// The last picture the caller was given, with the pixels of the screen it was made from.
pub(crate) struct Remembered {
    pub(crate) id: PictureId,
    pub(crate) screen: ScreenId,
    region: Region,
    fit: Option<(u32, u32)>,
    size: (u32, u32),
    source: Frame,
}

impl Remembered {
    pub(crate) fn make(
        screen: ScreenId,
        region: Region,
        fit: Option<(u32, u32)>,
        source: Frame,
    ) -> (Self, Picture) {
        let shown = source.fit(fit);
        let id = PictureId(NEXT.fetch_add(1, Ordering::Relaxed));
        let picture = Picture {
            id,
            screen,
            region,
            width: shown.width,
            height: shown.height,
            rgba: shown.rgba,
        };
        let remembered = Self {
            id,
            screen,
            region,
            fit,
            size: (picture.width, picture.height),
            source,
        };
        (remembered, picture)
    }

    /// Whether a look with these wishes would bring the very same picture.
    pub(crate) fn is_same(
        &self,
        screen: ScreenId,
        region: Region,
        fit: Option<(u32, u32)>,
        source: &Frame,
    ) -> bool {
        self.screen == screen && self.region == region && self.fit == fit && self.source == *source
    }

    /// Whether the screen looks different now, given all of it.
    pub(crate) fn changed(&self, now: &Frame) -> bool {
        now.cut(Some(self.region))
            .map_or(true, |(_, now)| now != self.source)
    }

    /// The place on the screen that a point in the picture means: the middle of what the point shows.
    pub(crate) fn position(&self, point: Point) -> Result<Position, Error> {
        let (width, height) = self.size;
        if point.x >= width || point.y >= height {
            return Err(Error::InvalidStep {
                what: format!(
                    "{}, {} is outside the picture of {width} x {height}",
                    point.x, point.y
                ),
            });
        }
        let place = |at: u32, start: u32, large: u32, small: u32| {
            let shown = shown_by(at, small, large);
            f64::from(start) + ((shown.start + shown.end) / 2) as f64
        };
        Ok(Position {
            screen: self.screen,
            x: place(point.x, self.region.x, self.region.width, width),
            y: place(point.y, self.region.y, self.region.height, height),
        })
    }

    /// Whether the surroundings of a place look as they did in the picture.
    pub(crate) fn looks_the_same(&self, at: Position, now: &Frame) -> bool {
        let Ok((_, now)) = now.cut(Some(self.region)) else {
            return false;
        };
        let around = |at: f64, start: u32, size: u32| {
            let at = at as u32 - start;
            let first = at.saturating_sub(REACH);
            (first, (at + REACH).min(size) - first)
        };
        let (x, width) = around(at.x, self.region.x, self.region.width);
        let (y, height) = around(at.y, self.region.y, self.region.height);
        let square = Region {
            x,
            y,
            width,
            height,
        };
        let (mut compared, mut different) = (0, 0);
        for row in 0..height {
            let before = self.source.row(square, row).as_chunks::<4>().0.iter();
            let pixels = before.zip(now.row(square, row).as_chunks::<4>().0);
            for (column, (before, after)) in (x..).zip(pixels) {
                let place = (column, y + row);
                if self.source.pointer.contains(&place) || now.pointer.contains(&place) {
                    continue;
                }
                compared += 1;
                let mut colours = before[..3].iter().zip(&after[..3]);
                if colours.any(|(before, after)| before.abs_diff(*after) > COLOUR_TOLERANCE) {
                    different += 1;
                }
            }
        }
        // What the pointer hides nobody has looked at. Too much of it is as good as a change. On a screen scaled to 200 %
        // it hides more than half at an edge, where the square is smaller.
        let all = width as usize * height as usize;
        compared * 4 >= all && different * ONE_IN <= compared
    }
}

#[cfg(test)]
#[path = "picture_tests.rs"]
mod tests;
