//! The window visits every monitor, and the pointer goes from one screen to another.

use haex_desktop_control::{Button, Picture, Point, Session, Step};
use winit::event_loop::EventLoopProxy;

use super::{
    Failure, HALF, MARKS, Order, Shared, act, click, clicks, lock, marks, others, pause, picture,
};

/// The window visits every monitor. Those may differ in size and scale.
pub(super) async fn all_monitors(
    seen: &Shared,
    window: &EventLoopProxy<Order>,
    session: &Session,
) -> Result<(), Failure> {
    let monitors = lock(seen).monitors;
    if monitors < 2 {
        return Ok(());
    }
    let mut visited = Vec::new();
    for monitor in 0..monitors {
        window
            .send_event(Order::Monitor(monitor))
            .map_err(|_| "no window")?;
        pause(1500).await;
        let Some((screen, first, points)) = shown(session).await? else {
            println!("monitor {monitor} is not shared");
            continue;
        };
        println!(
            "monitor {monitor} is screen {screen}, the picture has {} x {}, the window {:?}",
            first.width,
            first.height,
            lock(seen).size
        );
        if visited.contains(&screen) {
            return Err("two monitors are the same screen".into());
        }
        visited.push(screen);
        clicks(seen, session, first.id, &points, 100).await?;
        pointer_in_picture(seen, session, screen, points[2]).await?;
        let last = picture(session, screen).await?;
        others(seen, session, last.id, &points).await?;
        edges(seen, session, screen).await?;
        there_and_back(seen, session, screen, &points).await?;
    }
    Ok(())
}

/// At the edge to another screen a part of the pointer is on that one.
async fn edges(seen: &Shared, session: &Session, screen: usize) -> Result<(), Failure> {
    let mut events = session.events();
    let here = picture(session, screen).await?;
    let (right, bottom) = (here.width - 1, here.height - 1);
    let (x, y) = (here.width / 2, here.height / 2);
    let mut wrong = 0;
    for (x, y) in [
        (0, y),
        (3, y),
        (right, y),
        (right - 3, y),
        (x, 0),
        (x, 3),
        (x, bottom),
        (x, bottom - 3),
        (0, 0),
        // Again, where the pointer now hides much of the corner.
        (3, 3),
        (right, bottom),
    ] {
        let to = Point { x, y };
        act(seen, session, &[Step::Move { to }], Some(here.id)).await?;
        pause(150).await;
        if events.try_recv().is_ok() {
            wrong += 1;
            println!("at {x}, {y} the pointer was taken for the user's");
            session.resume()?;
        }
    }
    println!("at the edges: {wrong} of 11 taken for the user");
    Ok(())
}

/// The pointer leaves for another screen before each click. Nothing is clicked there: other programs may be there.
async fn there_and_back(
    seen: &Shared,
    session: &Session,
    screen: usize,
    points: &[Point],
) -> Result<(), Failure> {
    let wanted = marks(lock(seen).size);
    let others: Vec<usize> = (0..session.screens().len())
        .filter(|other| *other != screen)
        .collect();
    let (mut right, rounds) = (0, 50);
    for round in 0..rounds {
        let Some(other) = others.get(round % others.len().max(1)) else {
            return Ok(());
        };
        let there = picture(session, *other).await?;
        let to = Point {
            x: there.width / 2,
            y: there.height / 2,
        };
        act(seen, session, &[Step::Move { to }], Some(there.id)).await?;
        let here = picture(session, screen).await?;
        let mark = round % points.len();
        let before = lock(seen).clicks.len();
        let step = click(points[mark], Button::Left, 1);
        act(seen, session, &[step], Some(here.id)).await?;
        pause(100).await;
        let seen = lock(seen);
        match seen.clicks[before..] {
            [(_, x, y)]
                if (x - f64::from(wanted[mark].0)).abs() <= 3.0
                    && (y - f64::from(wanted[mark].1)).abs() <= 3.0 =>
            {
                right += 1;
            }
            _ => println!("there and back {round}: {:?}", &seen.clicks[before..]),
        }
    }
    println!("there and back: {right} of {rounds} clicks on the mark");
    Ok(())
}

/// The middle of the mark with this colour.
fn find(picture: &Picture, colour: u32) -> Option<Point> {
    let [_, red, green, blue] = colour.to_be_bytes();
    let hits = picture.rgba.chunks(4).enumerate().filter(|(_, pixel)| {
        let wanted = [red, green, blue];
        pixel
            .iter()
            .zip(wanted)
            .all(|(is, wanted)| is.abs_diff(wanted) < 12)
    });
    let (mut count, mut x, mut y) = (0u64, 0u64, 0u64);
    for (index, _) in hits {
        count += 1;
        x += index as u64 % u64::from(picture.width);
        y += index as u64 / u64::from(picture.width);
    }
    (count > 300).then(|| Point {
        x: (x / count) as u32,
        y: (y / count) as u32,
    })
}

/// The screen that shows the window, its picture and the marks in it.
pub(super) async fn shown(
    session: &Session,
) -> Result<Option<(usize, Picture, Vec<Point>)>, Failure> {
    for screen in 0..session.screens().len() {
        let picture = picture(session, screen).await?;
        if find(&picture, MARKS[0]).is_none() {
            continue;
        }
        let points: Vec<Point> = MARKS
            .iter()
            .filter_map(|colour| find(&picture, *colour))
            .collect();
        if points.len() != MARKS.len() {
            return Err(format!("only {} of {} marks found", points.len(), MARKS.len()).into());
        }
        // Only the last picture counts.
        return Ok(Some((screen, picture, points)));
    }
    Ok(None)
}

/// The pointer must not be in the picture: under it every place would look changed.
pub(super) async fn pointer_in_picture(
    seen: &Shared,
    session: &Session,
    screen: usize,
    mark: Point,
) -> Result<(), Failure> {
    let there = picture(session, screen).await?;
    act(seen, session, &[Step::Move { to: mark }], Some(there.id)).await?;
    for wait in [0, 50, 300] {
        pause(wait).await;
        let picture = picture(session, screen).await?;
        let around = |at: u32| at - HALF / 2..at + HALF / 2;
        let [_, red, green, blue] = MARKS[2].to_be_bytes();
        let others = around(mark.y)
            .flat_map(|y| around(mark.x).map(move |x| ((y * picture.width + x) * 4) as usize))
            .filter(|start| {
                let pixel = &picture.rgba[*start..start + 3];
                let differs = |(is, wanted): (&u8, u8)| is.abs_diff(wanted) > 12;
                pixel.iter().zip([red, green, blue]).any(differs)
            })
            .count();
        println!("under the pointer, {wait} ms later: {others} of 400 pixels are not the window's");
    }
    Ok(())
}
