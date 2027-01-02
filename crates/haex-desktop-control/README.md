# haex-desktop-control

Lets a program see the screen and operate pointer and keyboard, with a stop that works. It knows no model, no provider and no
approvals: those are the business of the program that uses it.

**State**: the rules, a stand-in for tests, Linux with Wayland, Windows and, as a trial, macOS. The elements of windows,
such as buttons and fields, can be listed and operated too, on Linux with limits (see below). On every other system `system()` answers `Unsupported`.

- **Linux** was tried on COSMIC 1.12, GNOME 51 and KDE Plasma 6.8. It needs a portal that opens the direct way for input
  (`ConnectToEIS`) and tells where the pointer is, and `login1`, which tells when the screen is locked.
  - It was tried with one and two screens, scaled from 100 to 200 % and turned, in virtual machines. On a real computer it was
    tried only with COSMIC and one screen, there also the elements of a form. Mirrored screens were not tried.
  - The sharing ends when a shared screen gets another size or scale, is turned, or stays away for a second. On GNOME it also ends
    when one gets another place among the others. Then ask for a new access. This is noticed only where the access includes the
    pointer. On KDE the sharing goes on after a half turn, and what is clicked is still right.
  - On GNOME the pointer goes to another screen by way of the middle of both, because the desktop stops it at the end of its panel.
  - In GNOME's dialog the user has to switch on "Allow Remote Interaction". Otherwise the access has pictures only, and `abilities`
    says so.
  - GNOME takes no text, only keys (it lacks `ei_text`). There a text is written with the keys of the user's keyboard, and a series
    with a character that has none, such as an emoji, is refused before its first step. All texts of a series
    are checked with the layout before it: to type in another one, switch to it in a series of its own. While an input method is
    on, such as one for Chinese, every text is refused, because the method would make another one of the keys.
  - Elements need `at-spi2-core`, which all three desktops bring along. They were tried with programs made with GTK 4 and Qt, with
    Firefox and with Chromium. The programs of GNOME and KDE list theirs. COSMIC's own list none: they wait for a screen reader.
    Chromium, and programs made with Electron, list theirs only if they were started while a program such as this library was
    asking for elements.
  - Wayland tells no program where an element is, so `position` is always empty, and lets none bring a window to the front. The
    elements of a window behind others can be operated all the same, but to press a field there fails, because what is typed
    would go to the window in front.
  - The list holds the windows of all programs, also of those on a screen that the user did not share. Without pointer and keyboard
    allowed, elements can be listed, but not operated.
  - KDE shows a larger pointer when it is shaken, and does not tell where it is as long as that lasts. The shaking counts as the
    user's movement when it begins, but what the user moves after that is not noticed. A step that takes the pointer elsewhere
    fails then and presses nothing. A click where the pointer was told last, and what is typed, still go out.
  - KDE lights up a corner of the screen when the pointer comes near it. That changes the picture, so a click there may need a new
    look.
- **Windows** was tried on Windows 11 with one screen. It asks the user nothing: any program may do this there, so the program that
  uses this library has to ask.
- **macOS** has to be 14 or newer. It ran only on the virtual Macs of GitHub so far, never on a real one with a person at it. The user has to allow the program
  two things in the system settings, "Screen & System Audio Recording" and "Accessibility", and start it again. Until then
  `access` fails and says which one is missing.

To only look, set `AccessOptions::screen_only`: the access then refuses every step that would operate, and on Linux the
system asks for the screen alone. `Backend::abilities` still describes an access that operates.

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
- **A stop holds.** `stop` works from any thread and never waits. It is checked before every single input, and what is held is
  released. A text goes in pieces of 100 characters, so at most one piece follows a stop. The same happens when the session is
  dropped, when nobody waits for a series any more, and when the calling program hangs for 5 seconds during a series. A program
  that hangs without a series sends nothing, but keeps the device until it ends.
- **Typing cannot flood the desktop.** There is a pause after every piece of a text and every shortcut, and a series may have
  150 pieces at most; more is refused before anything is written.
- **The user comes first.** When they move the pointer, the session pauses; when the screen is locked or the sharing ends, it
  stops. A system that would not tell this gives no access.
- **A question to the user holds the agent back.** While any program has a `DeviceHold`, no session gets anything through.
- **A position belongs to a picture.** It must be the last one, and the place must still look as it did there.
- **A click needs a pointer that arrived.** Otherwise nothing is pressed.
- **A series ends at the first step that fails** and says which.
- **The value of a password field is never handed out**, provided the system marks the field as one.
- **No picture and no typed text is written** to a disk or a log. `Debug` shows sizes only.

What it does not guarantee:

- A program in a sandbox with a runtime directory of its own does not see the sessions of others. Neither does one that runs
  as another user on the same desktop.
- Wayland does not tell who moved the pointer, only where it is. A movement of the user is not noticed where it ends at most 3
  pixels to each side of the place at which the pointer rested, or of one to which the agent sent it in the last half second.
  Neither is one to a screen that is not shared, until the pointer comes back.
- Where a text goes by keys, as on GNOME, a control or shift key that the user presses in the middle of a piece changes what is
  written. One that is held down already is noticed after a second, and the step fails. That may be in the middle of the text,
  as with a switch of the layout. The error says so.
- Windows lets nobody operate a program with higher rights, for example one started as administrator. Such a step fails and says
  so, and while such a window is in front, so does every other one.
- What a program tells of its elements is its own word. A program may list none, take a press and do nothing or do it only
  later, also after a stop, or give a password field that it does not mark as one.
- An element is operated only while it still has the name it was listed with. Unlike a click, this does not look at the place on
  the screen. A program that uses an element again for another thing with the same name, such as the button of another row,
  is not noticed: list again after scrolling. Only on Linux the name of the row is compared too.
- A list leaves out what is scrolled away and ends after 3000 elements, or with the first answer of the program after 5 seconds.
  A program that does not answer holds a call up for 10 seconds at most, and a stop ends the wait at once.
- Setting a text fails if the program keeps the old one or does not tell. Whether it changed the text, for example to fit a
  format, is not noticed, and of a password field nothing is known. Look, or list again.
- Windows presses a few elements, above all entries of older lists, by clicking with the mouse. That is held back, because it
  would skip the checks of a click, and the step fails and says so. For this, clicks and movements that other programs make are
  held back from the search for an element until 0.1 seconds after it was pressed, also those of a program for remote control.
  This ends four seconds after the press at the latest.
- GTK 4 lets nobody put the cursor into a field or choose an entry of a list. Such elements are listed without `press`: click, or
  use the keys. It does not mark a password field either. The library knows one by the dots in it, so an empty one counts as a
  field like any other.
- A menu of a Qt program opens by a press only after a click or a key went to its window.
- On Linux the first list takes about 1.5 seconds longer, because many programs begin to tell of their elements only when somebody
  asks. For that the system switches a setting on, on GNOME `toolkit-accessibility`. The library switches it off again at the
  end if it was off before, but not after a crash.
- On macOS a key of a shortcut that is a character, such as the C of Command and C, is looked up on the main thread. A session
  works on a thread of its own, so the main thread has to run its event loop, as in every program with windows. Without it the
  step fails after a second and says so.
- macOS leaves out the windows of the program that uses this library, and programs whose windows are all in the Dock. A closed menu
  is listed by its name only: press it, and list again for its entries. The menus are listed with the window in front, because
  they work on that one.
- Browsers and programs made with Chromium or Electron list their page on macOS only for assistive tools. To list the elements of
  such a window, the library tells the program that it is one. The program stays in that mode until it ends, which can make it slower.
- When a program opens a menu or a question by a press, macOS often gets no answer until that is closed. The step then counts as
  done after half a second.
- On Windows a program may open behind the others when the system does not let it come to the front. Look before you go on.

## License

MIT
