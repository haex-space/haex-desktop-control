//! A program without a model: opens a screen, looks at it, writes a word, stops.
//!
//! With the stand-in: `cargo run --example minimal --features stand-in`.
//! With this device: add `-- system`. That one only looks and does not touch anything.

use haex_desktop_control::stand_in::{Kind, StandIn};
use haex_desktop_control::{
    AccessOptions, Backend, Button, Look, LookResult, Point, Region, Session, SessionOptions, Step,
    system,
};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args().nth(1).as_deref() == Some("system") {
        let screen = system()?.access(AccessOptions::default()).await?;
        let session = Session::start(screen, SessionOptions::default()).await?;
        println!("{:?}", session.look(Look::default()).await?);
        session.end().await;
        return Ok(());
    }

    let device = StandIn::new();
    let window = device.add_window("Letter");
    let area = Region {
        x: 100,
        y: 100,
        width: 200,
        height: 40,
    };
    let field = device.add_field(window, Kind::Text, "Text", area);

    let screen = device.access(AccessOptions::default()).await?;
    let session = Session::start(screen, SessionOptions::default()).await?;
    let LookResult::Picture(picture) = session.look(Look::default()).await? else {
        return Err("the first look brings a picture".into());
    };
    let steps = [
        Step::Click {
            at: Point { x: 200, y: 120 },
            button: Button::Left,
            count: 1,
        },
        Step::Type {
            text: "Hello".into(),
        },
    ];
    let report = session.run(&steps, Some(picture.id)).await;
    println!(
        "{picture:?}, {report:?}, the field holds {:?}",
        device.text(field)
    );
    session.end().await;
    Ok(())
}
