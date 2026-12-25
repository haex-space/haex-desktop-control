# haex-desktop-control

Lets a program see the screen and operate pointer and keyboard, with a stop that works. It knows no model, no provider and no
approvals: those are the business of the program that uses it.

**State**: the rules and a stand-in for tests. The first system, Linux with Wayland, comes next; until then `system()` answers
`unsupported`.

## Use

```rust,no_run
use haex_desktop_control::*;

# async fn example() -> Result<(), Box<dyn std::error::Error>> {
let screen = system()?.access(AccessOptions::default()).await?;
let session = Session::start(screen, SessionOptions::default()).await?;
if let LookResult::Picture(picture) = session.look(Look::default()).await? {
    let click = Step::Click { at: Point { x: 200, y: 120 }, button: Button::Left, count: 1 };
    let report = session.run(&[click], Some(picture.id)).await;
    println!("{report:?}");
}
session.end().await;
# Ok(())
# }
```

`examples/minimal.rs` is a whole program. Tests use the feature `stand-in`: a screen in memory whose user and system interfere
when the test says so.

## What it guarantees

- **One session per device**, also between programs. A crash frees the device. `device_state()` tells a program that does not
  own the session whether an agent is at work.
- **A stop holds.** `stop` works from any thread and never waits. It is checked before every single input, also between two
  characters, and what is held is released. The same happens when the session is dropped, when nobody waits for a series any
  more, and when the calling program hangs for 5 seconds during a series. A program that hangs without a series sends nothing,
  but keeps the device until it ends.
- **A question to the user holds the agent back.** While any program has a `DeviceHold`, no session gets anything through.
- **A position belongs to a picture.** It must be the last one, and the place must still look as it did there.
- **A click needs a pointer that arrived.** Otherwise nothing is pressed.
- **A series ends at the first step that fails** and says which.
- **The value of a password field is never handed out**, provided the system marks the field as one.
- **No picture and no typed text is written** to a disk or a log. `Debug` shows sizes only.

What it does not guarantee: a program in a sandbox with a runtime directory of its own does not see the sessions of others.

## License

MIT
