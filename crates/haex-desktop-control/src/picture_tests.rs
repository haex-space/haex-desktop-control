use super::*;

const SCREEN: ScreenId = ScreenId(1);

fn plain(width: u32, height: u32) -> Frame {
    let rgba = [200, 200, 200, 255].repeat((width * height) as usize);
    Frame::new(width, height, rgba).expect("a frame")
}

/// Paints a rectangle black.
fn painted(mut frame: Frame, area: Region) -> Frame {
    for y in area.y..area.y + area.height {
        for x in area.x..area.x + area.width {
            let start = ((y * frame.width + x) * 4) as usize;
            frame.rgba[start..start + 3].fill(0);
        }
    }
    frame
}

fn area(x: u32, y: u32, width: u32, height: u32) -> Region {
    Region {
        x,
        y,
        width,
        height,
    }
}

fn remember(
    frame: &Frame,
    region: Option<Region>,
    fit: Option<(u32, u32)>,
) -> (Remembered, Picture) {
    let (region, source) = frame.cut(region).expect("the region is on the screen");
    Remembered::make(SCREEN, region, fit, source)
}

#[test]
fn debug_shows_the_size_and_no_pixel() {
    let frame = plain(40, 30);
    let (_, picture) = remember(&frame, None, None);
    assert_eq!(format!("{picture:?}"), "Picture(40 x 30)");
    assert_eq!(format!("{frame:?}"), "Frame(40 x 30)");
}

#[test]
fn a_picture_is_made_smaller_and_never_larger() {
    let frame = plain(2560, 1600);
    let size = |fit| {
        let (_, picture) = remember(&frame, None, fit);
        assert_eq!(
            picture.rgba.len() as u32,
            picture.width * picture.height * 4
        );
        assert!(
            picture
                .rgba
                .chunks(4)
                .all(|pixel| pixel == [200, 200, 200, 255])
        );
        (picture.width, picture.height)
    };
    assert_eq!(size(Some((1280, 1280))), (1280, 800));
    assert_eq!(size(Some((9999, 9999))), (2560, 1600));
    assert_eq!(size(Some((1, 1))), (1, 1));
    assert_eq!(size(None), (2560, 1600));
}

#[test]
fn a_point_means_its_place_on_the_screen() {
    let frame = plain(2560, 1600);
    let (picture, _) = remember(&frame, Some(area(1000, 500, 800, 400)), Some((400, 400)));
    let at = |x, y| picture.position(Point { x, y }).map(|at| (at.x, at.y));
    assert_eq!(at(0, 0), Ok((1001.0, 501.0)));
    assert_eq!(at(399, 199), Ok((1799.0, 899.0)));
    assert!(matches!(at(400, 0), Err(Error::InvalidStep { .. })));
    assert!(matches!(at(0, 200), Err(Error::InvalidStep { .. })));
}

#[test]
fn a_point_never_means_a_neighbour_of_what_it_shows() {
    let (picture, _) = remember(&plain(800, 10), None, Some((600, 10)));
    for x in 0..600 {
        let at = picture.position(Point { x, y: 0 }).expect("in the picture");
        assert!(
            shown_by(x, 600, 800).contains(&(at.x as usize)),
            "{x}: {at:?}"
        );
    }
}

#[test]
fn a_large_screen_in_one_pixel_keeps_its_colour() {
    let white = Frame::new(7680, 4320, vec![255; 7680 * 4320 * 4]).expect("a frame");
    assert_eq!(white.fit(Some((1, 1))).rgba, [255; 4]);
}

#[test]
fn a_region_beside_the_screen_is_refused() {
    let frame = plain(100, 100);
    for region in [
        area(0, 0, 0, 10),
        area(90, 0, 11, 10),
        area(0, 100, 1, 1),
        area(u32::MAX, 0, 2, 2),
    ] {
        let cut = frame.cut(Some(region));
        assert!(matches!(cut, Err(Error::InvalidStep { .. })), "{region:?}");
    }
}

#[test]
fn only_a_clear_difference_near_the_place_counts() {
    let before = plain(400, 400);
    let (picture, _) = remember(&before, None, None);
    let same_at = |x, y, now: &Frame| {
        let at = picture.position(Point { x, y }).expect("in the picture");
        picture.looks_the_same(at, now)
    };
    let dialog = painted(before.clone(), area(100, 100, 100, 60));
    assert!(!same_at(110, 110, &dialog));
    assert!(
        same_at(300, 300, &dialog),
        "a change far away does not count"
    );
    let text_cursor = painted(before.clone(), area(110, 110, 2, 20));
    assert!(same_at(110, 110, &text_cursor));
    let mut noise = before.clone();
    noise
        .rgba
        .iter_mut()
        .for_each(|value| *value = value.saturating_sub(20));
    assert!(same_at(110, 110, &noise));
    assert!(
        !same_at(0, 0, &painted(before.clone(), area(0, 0, 20, 20))),
        "in the corner"
    );
    assert!(
        !same_at(110, 110, &plain(300, 300)),
        "the screen has another size"
    );
}

fn pixels(area: Region) -> impl Iterator<Item = (u32, u32)> {
    (area.y..area.y + area.height)
        .flat_map(move |y| (area.x..area.x + area.width).map(move |x| (x, y)))
}

/// COSMIC paints it into the picture on some devices, and a second click at the same place failed.
#[test]
fn a_painted_pointer_is_no_change() {
    let (place, tip) = (area(100, 100, 14, 14), area(118, 104, 14, 14));
    let region = Some(area(50, 40, 300, 200));
    let at = Position {
        screen: SCREEN,
        x: 100.0,
        y: 100.0,
    };
    let empty = plain(400, 300);
    let with = |frame: Frame, area| painted(frame, area).with_pointer(pixels(area));

    let (before, _) = remember(&empty, region, None);
    assert!(before.looks_the_same(at, &with(empty.clone(), place)));
    assert!(!before.looks_the_same(at, &painted(empty.clone(), place)));
    // It was there when the picture was made, and is gone now.
    let (before, _) = remember(&with(empty.clone(), place), region, None);
    assert!(before.looks_the_same(at, &empty));
    // Beside it, a change counts as ever.
    let changed = painted(with(empty.clone(), place), area(118, 90, 10, 10));
    assert!(!before.looks_the_same(at, &changed));
    // A pointer that hides nearly everything vouches for nothing.
    let huge = with(empty.clone(), area(70, 70, 60, 60));
    assert!(!before.looks_the_same(at, &huge));
    assert!(before.looks_the_same(at, &with(empty, tip)));
}

/// On COSMIC at 200 % no second step was possible where the pointer was, close to the top of the screen.
#[test]
fn a_large_pointer_at_the_edge_leaves_enough_to_see() {
    let at = Position {
        screen: SCREEN,
        x: 100.0,
        y: 3.0,
    };
    // Of the square around it, which has 64 x 35 pixels.
    let pointer = area(90, 0, 36, 45);
    let empty = plain(400, 300);
    let with = |frame: Frame| painted(frame, pointer).with_pointer(pixels(pointer));
    let (before, _) = remember(&with(empty.clone()), None, None);
    assert!(before.looks_the_same(at, &with(empty.clone())));
    let changed = painted(empty, area(70, 0, 15, 15));
    assert!(!before.looks_the_same(at, &with(changed)));
}

#[test]
fn a_size_no_picture_can_have_is_refused() {
    for (width, height) in [(u32::MAX, u32::MAX), (1 << 31, 1 << 31), (0, 5), (2, 2)] {
        let frame = Frame::new(width, height, Vec::new());
        assert!(frame.is_err(), "{width} x {height}");
    }
}
