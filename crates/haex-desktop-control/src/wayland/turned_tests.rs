use super::*;

/// Of 3 x 2 pixels.
const CAME: [u8; 6] = [1, 2, 3, 4, 5, 6];

fn seen(told: Told) -> (Vec<u8>, (u32, u32)) {
    let turned = Turned::told(told).expect("known");
    let bytes = CAME.iter().flat_map(|pixel| [*pixel; 4]).collect();
    let pixels = turned.pixels(bytes, (3, 2));
    let pixels = pixels.chunks(4).map(|pixel| pixel[0]).collect();
    (pixels, turned.size((3, 2)))
}

#[test]
fn a_picture_is_turned_as_the_user_sees_it() {
    assert_eq!(seen(Told::NONE), (CAME.to_vec(), (3, 2)));
    assert_eq!(seen(Told::ROTATED90), (vec![4, 1, 5, 2, 6, 3], (2, 3)));
    assert_eq!(seen(Told::ROTATED180), (vec![6, 5, 4, 3, 2, 1], (3, 2)));
    assert_eq!(seen(Told::ROTATED270), (vec![3, 6, 2, 5, 1, 4], (2, 3)));
    assert_eq!(seen(Told::FLIPPED), (vec![3, 2, 1, 6, 5, 4], (3, 2)));
    assert_eq!(seen(Told::FLIPPED90), (vec![1, 4, 2, 5, 3, 6], (2, 3)));
    assert_eq!(seen(Told::FLIPPED180), (vec![4, 5, 6, 1, 2, 3], (3, 2)));
    assert_eq!(seen(Told::FLIPPED270), (vec![6, 3, 5, 2, 4, 1], (2, 3)));
}

/// As COSMIC 1.12 told them for a screen of 1920 x 1080 that was turned by 90 degrees.
#[test]
fn the_pointer_is_turned_the_other_way() {
    let turned = Turned::told(Told::ROTATED90).expect("known").back();
    let place = |at| turned.place(at, (1920, 1080));
    assert_eq!(place((1440, 270)), (270, 480));
    assert_eq!(place((192, 108)), (108, 1728));
    assert_eq!(place((0, 1079)), (1079, 1919), "still in the picture");
    let half = Turned::told(Told::ROTATED180).expect("known");
    assert_eq!(half.back(), half);
    // The pointer of the next screen, which only reaches into this one.
    assert_eq!(half.place((-3, 5), (1920, 1080)), (1923, 1075));
    let same = Turned::default();
    assert_eq!(same.place((-3, 5), (1920, 1080)), (-3, 5));
}
