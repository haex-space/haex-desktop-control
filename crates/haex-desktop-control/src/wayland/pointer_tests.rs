use super::*;

#[test]
fn the_pointer_covers_its_pixels_and_those_beside_them() {
    // One visible pixel, at the lower right of a bitmap of 3 x 3, of which the middle clicks.
    let alpha = |x, y| if (x, y) == (2, 2) { 255 } else { 0 };
    let shape = shape(alpha, (3, 3), (1, 1));
    let all: Vec<_> = (0..=2).flat_map(|y| (0..=2).map(move |x| (x, y))).collect();
    assert_eq!(shape, all);
    let mut pointer = Pointer {
        shape,
        ..Pointer::default()
    };
    let begun = Instant::now();
    pointer.moved(begun, (-1, 5));
    let on_screen: Vec<_> = pointer.pixels(begun).collect();
    assert_eq!(on_screen, [(0, 5), (1, 5), (0, 6), (1, 6), (0, 7), (1, 7)]);
}

#[test]
fn a_scaled_pointer_covers_more() {
    assert_eq!(scale((1920, 1080), Some((1280, 720))), 1.5);
    // Turned.
    assert_eq!(scale((1080, 1920), Some((1280, 720))), 1.5);
    assert_eq!(scale((1920, 1080), None), 1.0);
    let mut pixels = enlarged(&[(-1, 0), (0, 0)], 1.5);
    pixels.sort_by_key(|(x, y)| (*y, *x));
    let row = |y| (-2..2).map(move |x| (x, y));
    assert_eq!(pixels, row(0).chain(row(1)).collect::<Vec<_>>());
}

#[test]
fn the_place_the_pointer_just_left_counts_for_a_moment() {
    let mut pointer = Pointer {
        shape: vec![(0, 0)],
        ..Pointer::default()
    };
    let begun = Instant::now();
    let after = |millis| begun + Duration::from_millis(millis);
    pointer.moved(begun, (1, 1));
    // It stood there for long and left just now.
    pointer.moved(after(5000), (2, 2));
    pointer.moved(after(5010), (3, 3));
    let covers = |millis| pointer.pixels(after(millis)).collect::<Vec<_>>();
    assert_eq!(covers(5100), [(1, 1), (2, 2), (3, 3)]);
    assert_eq!(covers(5155), [(2, 2), (3, 3)]);
    assert_eq!(covers(9000), [(3, 3)]);
}
