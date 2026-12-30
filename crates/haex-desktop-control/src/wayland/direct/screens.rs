//! Where the shared screens are for the pointer, and whether they are still as they were.
//!
//! When a screen changes, no picture tells: GNOME sends none any more, and COSMIC goes on with the last one of the old size.
//! Only the devices for input are always replaced.

use std::time::{Duration, Instant};

use reis::ei;
use reis::event::Region;

use super::{Direct, Known};
use crate::error::Error;
use crate::wayland::Place;

/// How long a screen may be missing while the system replaces its devices.
const REPLACING: Duration = Duration::from_secs(1);

/// A screen as it was when the user shared it.
pub(super) struct Kept {
    place: Place,
    size: (u32, u32),
    scale: f32,
}

impl Direct {
    /// The part of a device that stands for the screen. There can be one device for all screens or one for each.
    pub(super) fn place(
        &self,
        to: &Place,
    ) -> Result<(&Known, ei::PointerAbsolute, &Region), Error> {
        self.find::<ei::PointerAbsolute>()?;
        let all: Vec<_> = self
            .ready::<ei::PointerAbsolute>()
            .flat_map(|(known, pointer)| {
                let regions = known.device.regions().iter();
                regions.map(move |region| (known, pointer.clone(), region))
            })
            .collect();
        let regions = all.iter().map(|(_, _, region)| *region).collect();
        let found = pick(regions, to).and_then(|index| all.get(index).cloned());
        found.ok_or_else(|| {
            Error::system("the system does not say where the screen is for the pointer")
        })
    }

    /// Also on a device that is paused.
    fn region(&self, screen: &Place) -> Option<&Region> {
        let devices = self.devices.iter().rev();
        let regions: Vec<_> = devices.flat_map(|known| known.device.regions()).collect();
        pick(regions.clone(), screen).map(|index| regions[index])
    }

    /// How large the screen is for the pointer, which is less than its pixels when it is scaled.
    pub(in crate::wayland) fn size_of(&self, screen: &Place) -> Option<(u32, u32)> {
        let region = self.region(screen)?;
        Some((region.width, region.height))
    }

    /// From now on the connection ends when one of these screens gets another size or scale, is turned or goes away.
    pub(in crate::wayland) fn keep<'a>(&mut self, screens: impl Iterator<Item = &'a Place>) {
        let kept = screens.filter_map(|place| {
            let region = self.region(place)?;
            Some(Kept {
                place: place.clone(),
                size: (region.width, region.height),
                scale: region.scale,
            })
        });
        self.kept = kept.collect();
    }

    pub(super) fn compare(&mut self) -> Result<(), Error> {
        let mut missing = false;
        for kept in &self.kept {
            match self.region(&kept.place) {
                Some(now) if (now.width, now.height) == kept.size && now.scale == kept.scale => {}
                Some(_) => return Err(Error::system("a shared screen has changed")),
                None => missing = true,
            }
        }
        self.missing = missing.then(|| self.missing.unwrap_or_else(Instant::now));
        Ok(())
    }

    /// When a screen that is missing now is gone for good.
    pub(in crate::wayland) fn gone_at(&self) -> Option<Instant> {
        self.missing.map(|since| since + REPLACING)
    }
}

/// The one that stands for the screen, by its name if the system gives one.
fn pick(all: Vec<&Region>, to: &Place) -> Option<usize> {
    let named = |region: &&Region| to.name.is_some() && region.mapping_id == to.name;
    let placed =
        |region: &&Region| to.position == Some((region.x.cast_signed(), region.y.cast_signed()));
    let only = (all.len() == 1 && to.only).then_some(0);
    let mut regions = all.iter();
    let named = regions.position(named);
    named.or_else(|| all.iter().position(placed)).or(only)
}

#[cfg(test)]
#[path = "screens_tests.rs"]
mod tests;
