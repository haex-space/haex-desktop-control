use super::*;
use crate::backend::Backend;
use crate::session::{Session, SessionOptions};
use crate::stand_in::StandIn;
use crate::types::{Key, Look, Step};
use crate::{Button, Point};

async fn viewing(screen: &StandIn, directory: &std::path::Path) -> Session {
    let options = AccessOptions {
        screen_only: true,
        ..AccessOptions::default()
    };
    let access = screen.access(options).await.expect("access");
    let session = Session::start(access, SessionOptions::in_directory(directory)).await;
    session.expect("the device is free")
}

#[tokio::test]
async fn a_look_only_access_refuses_every_step_and_stays_usable() {
    let screen = StandIn::new();
    let directory = tempfile::tempdir().expect("a directory");
    let session = viewing(&screen, directory.path()).await;
    let abilities = session.abilities();
    assert!(abilities.picture && !abilities.pointer && !abilities.keyboard);
    assert!(!abilities.open_program);
    let steps = [
        Step::Keys {
            keys: vec![Key::Character('x')],
        },
        Step::Type { text: "x".into() },
        Step::Click {
            at: Point { x: 1, y: 1 },
            button: Button::Left,
            count: 1,
        },
        Step::OpenProgram { name: "x".into() },
    ];
    for step in steps {
        let report = session.run(std::slice::from_ref(&step), None).await;
        let code = report.failed.map(|failed| failed.error.code());
        assert_eq!(code, Some("unsupported"), "{step:?}");
    }
    assert!(screen.inputs().is_empty());
    let look = session.look(Look::default()).await;
    assert!(look.is_ok(), "the session goes on: {look:?}");

    session.pause();
    let report = session.run(&[Step::Type { text: "x".into() }], None).await;
    let code = report.failed.map(|failed| failed.error.code());
    assert_eq!(code, Some("paused"));
}
