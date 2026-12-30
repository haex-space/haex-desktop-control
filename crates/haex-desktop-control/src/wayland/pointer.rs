//! Which pixels of a picture the pointer may cover: it is painted into it on some systems.

use std::collections::{HashSet, VecDeque};
use std::time::{Duration, Instant};

use pipewire::spa::buffer::meta::MetaCursor;
use pipewire::spa::param::video::VideoFormat;

/// How long the pixels may still show the pointer where it no longer is.
const LAG: Duration = Duration::from_millis(150);
/// Along one side, in pixels.
pub(super) const LARGEST: u32 = 1024;

/// Where the pointer is and was a moment ago, the newest last, and its shape as the pixels around that place.
#[derive(Default)]
pub(super) struct Pointer {
    at: VecDeque<(Instant, (i32, i32))>,
    pub(super) shape: Vec<(i32, i32)>,
}

impl Pointer {
    pub(super) fn moved(&mut self, now: Instant, to: (i32, i32)) {
        if self.at.back().is_some_and(|(_, at)| *at == to) {
            return;
        }
        // Until this moment it was at the last place, so that one stays however old it is.
        while self
            .at
            .get(1)
            .is_some_and(|(since, _)| now.duration_since(*since) > LAG)
        {
            self.at.pop_front();
        }
        self.at.push_back((now, to));
    }

    pub(super) fn pixels(&self, now: Instant) -> impl Iterator<Item = (u32, u32)> {
        let left = self.at.iter().skip(1).map(|(since, _)| Some(*since));
        // Each place with the time at which the pointer left it. It has not left the last one.
        let places = self.at.iter().zip(left.chain([None]));
        places
            .filter(move |(_, left)| left.is_none_or(|left| now.duration_since(left) <= LAG))
            .flat_map(|((_, at), _)| self.shape.iter().map(move |pixel| (at, pixel)))
            .filter_map(|(at, pixel)| {
                let x = at.0.checked_add(pixel.0)?;
                let y = at.1.checked_add(pixel.1)?;
                Some((x.try_into().ok()?, y.try_into().ok()?))
            })
    }
}

/// The pixels that are not transparent, and those beside them, around the point that clicks.
fn shape(
    alpha: impl Fn(i32, i32) -> u8,
    (width, height): (i32, i32),
    tip: (i32, i32),
) -> Vec<(i32, i32)> {
    let mut shape = Vec::new();
    for y in -1..=height {
        for x in -1..=width {
            let near = (y - 1..=y + 1).flat_map(|y| (x - 1..=x + 1).map(move |x| (x, y)));
            let inside = |(x, y): &(i32, i32)| (0..width).contains(x) && (0..height).contains(y);
            if near.filter(inside).any(|(x, y)| alpha(x, y) > 0) {
                shape.push((x - tip.0, y - tip.1));
            }
        }
    }
    shape
}

/// How many pixels stand for one of the desktop's. The longer sides are compared, because a screen may be turned.
pub(super) fn scale(pixels: (u32, u32), size: Option<(u32, u32)>) -> f64 {
    let size = size.map_or(0, |size| size.0.max(size.1));
    if size == 0 {
        return 1.0;
    }
    let scale = f64::from(pixels.0.max(pixels.1)) / f64::from(size);
    scale.clamp(1.0, 8.0)
}

/// The shape with every pixel this many times as large.
fn enlarged(shape: &[(i32, i32)], scale: f64) -> Vec<(i32, i32)> {
    let along = |at: i32| {
        let start = (f64::from(at) * scale).floor() as i32;
        start..(f64::from(at + 1) * scale).ceil() as i32
    };
    let all: HashSet<_> = shape
        .iter()
        .flat_map(|(x, y)| along(*y).flat_map(|y| along(*x).map(move |x| (x, y))))
        .collect();
    all.into_iter().collect()
}

/// The pointer's new shape. `None` when it says nothing about it, and no pixels when the pointer is invisible.
pub(super) fn read_shape(pointer: &MetaCursor, scale: f64) -> Option<Vec<(i32, i32)>> {
    let bitmap = pointer.bitmap()?;
    if bitmap.offset() == 0 {
        return Some(Vec::new());
    }
    let alpha = match bitmap.format() {
        VideoFormat::BGRA | VideoFormat::RGBA => 3,
        VideoFormat::ARGB | VideoFormat::ABGR => 0,
        _ => return None,
    };
    let (width, height) = (bitmap.size().width, bitmap.size().height);
    let stride = usize::try_from(bitmap.stride()).ok()?;
    if width > LARGEST || height > LARGEST || stride < width as usize * 4 {
        return None;
    }
    let bytes = bitmap.bitmap_data()?;
    let alpha = |x: i32, y: i32| bytes[y as usize * stride + x as usize * 4 + alpha];
    let tip = (pointer.hotspot().x, pointer.hotspot().y);
    let shape = shape(alpha, (width as i32, height as i32), tip);
    Some(if scale > 1.0 {
        enlarged(&shape, scale)
    } else {
        shape
    })
}

#[cfg(test)]
#[path = "pointer_tests.rs"]
mod tests;
