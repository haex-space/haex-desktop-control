//! Doing things: the one place from which input goes to the system.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::time::{sleep, sleep_until};

use crate::backend::{MayAct, Press, Screen};
use crate::control::{Control, Turn};
use crate::error::Error;
use crate::lock::HoldCheck;
use crate::picture::{Frame, Remembered};
use crate::types::{
    Button, Element, Failure, Key, Look, LookResult, PictureId, Point, Position, Report, ScreenId,
    Step, WindowId,
};

/// The pointer has arrived when it is this near, in pixels.
const NEAR: f64 = 3.0;
/// How often a movement is sent before giving up, and how long each may take.
const MOVES: u32 = 3;
const ARRIVAL: Duration = Duration::from_millis(100);
/// How long the system may take to release one key before it is given up.
const RELEASE: Duration = Duration::from_millis(200);
/// How long the system may take for what is still on its way when a series ends.
const SETTLED: Duration = Duration::from_secs(1);
/// Between two clicks of a double click, two movements of a drag, and two presses of keys.
const BETWEEN: Duration = Duration::from_millis(20);
const DRAG_MOVES: u32 = 10;
/// A text goes in pieces of this many characters, with a pause after each, and a series has at most so many pieces.
///
/// Typing can make a desktop pass open files between its programs. Where they come faster than they are taken they pile up,
/// and past the limit of the user every program that passes files fails, also the desktop's own. On COSMIC 1.12, 1000
/// characters sent one by one left nearly 4000 files waiting and brought the desktop down. There, every piece also makes
/// Xwayland load two keyboard tables, for up to 100 ms each: with a shorter pause they pile up as long as text comes.
/// A stop comes at most one piece late.
const PIECE: usize = 100;
const AFTER_TEXT: Duration = Duration::from_millis(250);
const MOST_PIECES: usize = 150;
/// Between the parts of a piece, where the system wants them. On GNOME 51 without a pause, characters with an accent overtook
/// others; 10 ms were enough on a machine with twice as much to do as it has processors.
const BETWEEN_PARTS: Duration = Duration::from_millis(50);
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// The steps are done; whether they changed something is worth no longer wait.
const LAST_LOOK: Duration = Duration::from_secs(1);
const BETWEEN_LOOKS: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Key(Key),
    Button(Button),
}

/// A part of a text that goes to the system in one go.
#[derive(Debug, PartialEq, Eq)]
enum Piece {
    Text(String),
    Key(Key),
}

fn pieces(text: &str) -> Vec<Piece> {
    let mut pieces = Vec::new();
    let mut plain = String::new();
    let mut length = 0;
    // Windows writes its line ends with two characters, which would press enter twice.
    for character in text.replace("\r\n", "\n").chars() {
        let key = match character {
            '\n' | '\r' => Some(Key::Enter),
            '\t' => Some(Key::Tab),
            _ => None,
        };
        if (key.is_some() || length == PIECE) && length > 0 {
            pieces.push(Piece::Text(std::mem::take(&mut plain)));
            length = 0;
        }
        match key {
            Some(key) => pieces.push(Piece::Key(key)),
            None => {
                plain.push(character);
                length += 1;
            }
        }
    }
    if length > 0 {
        pieces.push(Piece::Text(plain));
    }
    pieces
}

/// What of a text goes as text: line ends and tabs are keys of their own.
fn plain(text: &str) -> String {
    text.replace(|one: char| one.is_control(), " ")
}

/// Before the first step, so that no half of a text is written.
fn check_texts(steps: &[Step]) -> Result<(), Failure> {
    let mut count = 0;
    for (index, step) in steps.iter().enumerate() {
        let Step::Type { text } = step else { continue };
        let refused = |what| {
            let error = Error::InvalidStep { what };
            Err(Failure { step: index, error })
        };
        let written = |character: &char| matches!(character, '\n' | '\r' | '\t');
        if text.chars().any(|one| one.is_control() && !written(&one)) {
            return refused("a character that no key can write".into());
        }
        // No text that long fits, so it need not be cut to know that.
        let long = text.chars().nth(PIECE * MOST_PIECES).is_some();
        count += if long {
            MOST_PIECES + 1
        } else {
            pieces(text).len()
        };
        if count <= MOST_PIECES {
            continue;
        }
        return refused(format!(
            "too much text at once: {MOST_PIECES} pieces are allowed. A piece has up to {PIECE} \
                 characters, a line end or a tab is one of its own. Look whether the text arrives, then go on"
        ));
    }
    Ok(())
}

pub(crate) struct Hands {
    screen: Box<dyn Screen>,
    control: Arc<Control>,
    hold: Arc<HoldCheck>,
    turn: Turn,
    held: Vec<Held>,
    /// When the next piece of text may follow.
    text_from: Option<tokio::time::Instant>,
    /// A piece of text was sent and not answered.
    typing: bool,
    /// Steps were begun, and the system has not confirmed since that everything got through.
    unconfirmed: bool,
    last: Option<Remembered>,
}

impl Hands {
    pub(crate) fn new(screen: Box<dyn Screen>, control: Arc<Control>, hold: HoldCheck) -> Self {
        Self {
            screen,
            turn: control.turn(),
            control,
            hold: Arc::new(hold),
            held: Vec::new(),
            text_from: None,
            typing: false,
            unconfirmed: false,
            last: None,
        }
    }

    pub(crate) fn into_screen(self) -> Box<dyn Screen> {
        self.screen
    }

    /// Before every look and every series.
    pub(crate) fn begin_turn(&mut self) -> Turn {
        self.turn = self.control.turn();
        self.turn
    }

    /// Forgets the last picture, because the caller never got it.
    pub(crate) fn forget_picture(&mut self) {
        self.last = None;
    }

    pub(crate) async fn look(&mut self, options: Look) -> Result<LookResult, Error> {
        self.may_act().await?;
        let screen = match options.screen {
            Some(screen) => screen,
            None => self.main_screen()?,
        };
        let whole = self.screen.frame(screen).await?;
        let (region, source) = whole.cut(options.region)?;
        if let Some(last) = &self.last
            && !options.always
            && last.is_same(screen, region, options.fit, &source)
        {
            return Ok(LookResult::Unchanged(last.id));
        }
        let (remembered, picture) = Remembered::make(screen, region, options.fit, source);
        self.last = Some(remembered);
        Ok(LookResult::Picture(picture))
    }

    fn main_screen(&self) -> Result<ScreenId, Error> {
        let screens = self.screen.screens();
        let main = screens
            .first()
            .ok_or_else(|| Error::system("there is no screen"))?;
        Ok(main.id)
    }

    pub(crate) async fn elements(
        &mut self,
        window: Option<WindowId>,
    ) -> Result<Vec<Element>, Error> {
        let may_act = self.may_act_later().await?;
        let mut elements = self.screen.elements(window, may_act).await?;
        for element in &mut elements {
            if element.secret {
                element.value = None;
            }
        }
        Ok(elements)
    }

    pub(crate) async fn run(&mut self, steps: &[Step], picture: Option<PictureId>) -> Report {
        let turn = self.begin_turn();
        let mut checked = check_texts(steps);
        if checked.is_ok() {
            checked = self.writable(steps).await;
        }
        if let Err(failure) = checked {
            return Report {
                done: 0,
                failed: Some(failure),
                changed: None,
            };
        }
        self.unconfirmed = true;
        let mut done = 0;
        let mut failed = None;
        for step in steps {
            // A stop also ends what only waits, and a call to the system that does not return.
            let control = self.control.clone();
            let result = tokio::select! {
                biased;
                halted = control.halted(turn) => Err(halted),
                result = self.step(step, picture) => result,
            };
            if let Err(error) = result {
                failed = Some(Failure { step: done, error });
                break;
            }
            done += 1;
        }
        Report {
            done,
            failed,
            changed: self.changed().await,
        }
    }

    /// Some systems know only the characters of the user's keyboard.
    async fn writable(&mut self, steps: &[Step]) -> Result<(), Failure> {
        let control = self.control.clone();
        for (step, one) in steps.iter().enumerate() {
            let Step::Type { text } = one else { continue };
            let text = plain(text);
            tokio::select! {
                biased;
                // That is no fault of the text: the series never began.
                error = control.halted(self.turn) => return Err(Failure { step: 0, error }),
                parts = self.screen.text_parts(&text) => {
                    parts.map_err(|error| Failure { step, error })?;
                }
            }
        }
        Ok(())
    }

    async fn changed(&mut self) -> Option<bool> {
        let last = self.last.as_ref()?;
        let control = self.control.clone();
        let now = tokio::select! {
            biased;
            _ = control.halted(self.turn) => return None,
            now = tokio::time::timeout(LAST_LOOK, self.screen.frame(last.screen)) => now.ok()?.ok()?,
        };
        Some(last.changed(&now))
    }

    async fn step(&mut self, step: &Step, picture: Option<PictureId>) -> Result<(), Error> {
        match step {
            Step::Move { to } => {
                self.aim(*to, picture).await?;
            }
            Step::Click { at, button, count } => {
                if !(1..=3).contains(count) {
                    return Err(Error::InvalidStep {
                        what: format!("{count} clicks"),
                    });
                }
                self.aim(*at, picture).await?;
                for click in 0..*count {
                    if click > 0 {
                        sleep(BETWEEN).await;
                    }
                    self.press(Held::Button(*button)).await?;
                    self.release(Held::Button(*button)).await?;
                }
            }
            Step::Drag { from, to } => self.drag(*from, *to, picture).await?,
            Step::Scroll { at, right, down } => {
                self.aim(*at, picture).await?;
                self.may_act().await?;
                self.screen.scroll(*right, *down).await?;
            }
            Step::Type { text } => self.type_text(text).await?,
            Step::Keys { keys } => self.keys(keys).await?,
            Step::PressElement { element } => {
                let may_act = self.may_act_later().await?;
                self.screen.press_element(*element, may_act).await?;
            }
            Step::SetElementText { element, text } => {
                let may_act = self.may_act_later().await?;
                self.screen
                    .set_element_text(*element, text, may_act)
                    .await?;
            }
            Step::OpenProgram { name } => {
                let may_start = self.may_act_later().await?;
                self.screen.open_program(name, may_start).await?;
            }
            Step::Wait { at_most } => self.wait((*at_most).min(LONGEST_WAIT)).await?,
        }
        Ok(())
    }

    async fn keys(&mut self, keys: &[Key]) -> Result<(), Error> {
        let mut seen = HashSet::new();
        let twice = !keys.iter().all(|key| seen.insert(*key));
        let unknown = keys
            .iter()
            .any(|key| matches!(key, Key::Function(number) if !(1..=24).contains(number)));
        if keys.is_empty() || twice || unknown {
            return Err(Error::InvalidStep {
                what: "keys must be named, each once, and function keys go from 1 to 24".into(),
            });
        }
        for key in keys {
            self.press(Held::Key(*key)).await?;
        }
        for key in keys.iter().rev() {
            self.release(Held::Key(*key)).await?;
        }
        sleep(BETWEEN).await;
        Ok(())
    }

    async fn drag(
        &mut self,
        from: Point,
        to: Point,
        picture: Option<PictureId>,
    ) -> Result<(), Error> {
        // Both ends are checked before the button goes down: afterwards there is no way back without dropping something.
        let end = self.place(to, picture).await?;
        let start = self.aim(from, picture).await?;
        self.press(Held::Button(Button::Left)).await?;
        // Programs notice a drag by movements, not by a jump.
        for part in 1..DRAG_MOVES {
            let part = f64::from(part) / f64::from(DRAG_MOVES);
            self.may_act().await?;
            self.screen
                .move_pointer(Position {
                    screen: start.screen,
                    x: start.x + (end.x - start.x) * part,
                    y: start.y + (end.y - start.y) * part,
                })
                .await?;
            sleep(BETWEEN).await;
        }
        self.arrive(end).await?;
        self.release(Held::Button(Button::Left)).await
    }

    /// Moves the pointer to a point of the picture, if the place still looks as it did there.
    async fn aim(&mut self, point: Point, picture: Option<PictureId>) -> Result<Position, Error> {
        let position = self.place(point, picture).await?;
        self.arrive(position).await?;
        Ok(position)
    }

    /// The place on the screen that a point of the picture means, if it still looks as it did there.
    async fn place(&mut self, point: Point, picture: Option<PictureId>) -> Result<Position, Error> {
        let asked = picture.ok_or(Error::PictureRequired)?;
        let last = self
            .last
            .as_ref()
            .filter(|last| last.id == asked)
            .ok_or(Error::PictureOutdated)?;
        let position = last.position(point)?;
        let now = self.screen.frame(position.screen).await?;
        if last.looks_the_same(position, &now) {
            Ok(position)
        } else {
            Err(Error::PictureOutdated)
        }
    }

    /// Systems lose movements, above all the first one. Only a pointer that is known to be there may press something.
    async fn arrive(&mut self, to: Position) -> Result<(), Error> {
        for _ in 0..MOVES {
            self.may_act().await?;
            self.screen.move_pointer(to).await?;
            let sent = Instant::now();
            while sent.elapsed() < ARRIVAL {
                if let Some(at) = self.screen.pointer().await?
                    && at.screen == to.screen
                    && (at.x - to.x).abs() <= NEAR
                    && (at.y - to.y).abs() <= NEAR
                {
                    return Ok(());
                }
                sleep(Duration::from_millis(5)).await;
            }
        }
        Err(Error::PointerNotThere)
    }

    /// The time counts for everything in it, also for a system that is slow to show its screen.
    async fn wait(&mut self, at_most: Duration) -> Result<(), Error> {
        let change = tokio::time::timeout(at_most, self.change()).await;
        change.unwrap_or(Ok(()))
    }

    async fn change(&mut self) -> Result<(), Error> {
        if !self.screen.abilities().picture {
            // Nobody would notice a change.
            std::future::pending::<()>().await;
        }
        let screen = match &self.last {
            Some(last) => last.screen,
            None => self.main_screen()?,
        };
        let before: Frame = self.screen.frame(screen).await?;
        loop {
            sleep(BETWEEN_LOOKS).await;
            if self.screen.frame(screen).await? != before {
                return Ok(());
            }
        }
    }

    /// Asked before every input. It also gives way for a moment: a system that takes every input at once would otherwise
    /// leave no time to notice that nobody waits for the series any more.
    async fn may_act(&self) -> Result<(), Error> {
        tokio::task::yield_now().await;
        may_act(&self.control, self.turn, &self.hold)
    }

    /// Asks now, and gives the system the same question for the moment before it does something that takes a while to reach.
    async fn may_act_later(&self) -> Result<MayAct, Error> {
        self.may_act().await?;
        let (control, turn, hold) = (self.control.clone(), self.turn, self.hold.clone());
        Ok(Box::new(move || may_act(&control, turn, &hold)))
    }

    fn text_typed(&mut self) {
        self.typing = false;
        self.text_from = Some(tokio::time::Instant::now() + AFTER_TEXT);
    }

    /// The pause after a piece of text. It is due also when the series has ended meanwhile.
    pub(crate) async fn text_settled(&self) {
        if let Some(from) = self.text_from {
            sleep_until(from).await;
        }
    }

    async fn type_text(&mut self, text: &str) -> Result<(), Error> {
        // The steps before may have changed the keyboard. All of the text, so that no half of it is written.
        self.screen.text_parts(&plain(text)).await?;
        let mut begun = false;
        for piece in pieces(text) {
            let result = match piece {
                Piece::Text(text) => self.type_piece(&text, &mut begun).await,
                Piece::Key(key) => self.type_key(key, &mut begun).await,
            };
            match result {
                Err(Error::InvalidStep { what }) if begun => {
                    let what = format!(
                        "the text stopped in the middle, so a part of it is there already: look before you go on. \
                         Why, with characters counted from where it stopped: {what}"
                    );
                    return Err(Error::InvalidStep { what });
                }
                result => result?,
            }
        }
        Ok(())
    }

    async fn type_piece(&mut self, text: &str, begun: &mut bool) -> Result<(), Error> {
        // An earlier series may have been given up in its pause.
        self.text_settled().await;
        let parts = self.screen.text_parts(text).await?;
        for (index, part) in parts.iter().enumerate() {
            if index > 0 {
                sleep(BETWEEN_PARTS).await;
            }
            self.may_act().await?;
            // Noted first: if the call is given up halfway, it may be typed all the same.
            self.typing = true;
            self.screen.type_text(part).await?;
            self.text_typed();
            *begun = true;
        }
        self.text_settled().await;
        Ok(())
    }

    async fn type_key(&mut self, key: Key, begun: &mut bool) -> Result<(), Error> {
        self.press(Held::Key(key)).await?;
        *begun = true;
        self.release(Held::Key(key)).await?;
        sleep(BETWEEN).await;
        Ok(())
    }

    async fn press(&mut self, what: Held) -> Result<(), Error> {
        self.may_act().await?;
        if let Held::Key(key) = what {
            self.screen.find_key(key).await?;
            // That may have taken long.
            self.may_act().await?;
        }
        // Noted first: if the call is given up halfway, it may have been pressed all the same.
        self.held.push(what);
        self.send(what, Press::Down).await
    }

    async fn release(&mut self, what: Held) -> Result<(), Error> {
        self.send(what, Press::Up).await?;
        // Nearly always the last one.
        if let Some(at) = self.held.iter().rposition(|held| *held == what) {
            self.held.remove(at);
        }
        Ok(())
    }

    async fn send(&mut self, what: Held, press: Press) -> Result<(), Error> {
        match what {
            Held::Key(key) => self.screen.key(key, press).await,
            Held::Button(button) => self.screen.button(button, press).await,
        }
    }

    /// Asks nobody whether it may: releasing is always right. After it nothing is on its way to the system any more. What
    /// cannot be released or never arrives goes with the access itself, so the session ends then and the access is not used
    /// again.
    pub(crate) async fn release_all(&mut self) -> Result<(), Error> {
        while let Some(what) = self.held.pop() {
            let released = tokio::time::timeout(RELEASE, self.send(what, Press::Up)).await;
            if let Err(error) = released.unwrap_or_else(|_| Err(Error::system("no answer"))) {
                return Err(self.give_up(error));
            }
        }
        let gone = !self.control.has_screen();
        if gone && !(self.unconfirmed && self.screen.input_outlives_sharing()) {
            // The way to the system is gone, and with it what was still on it.
            return Ok(());
        }
        let settled = tokio::time::timeout(SETTLED, self.screen.settled()).await;
        if let Err(error) = settled.unwrap_or_else(|_| Err(Error::system("no answer"))) {
            return Err(self.give_up(error));
        }
        self.unconfirmed = false;
        if self.typing {
            self.text_typed();
        }
        Ok(())
    }

    fn give_up(&mut self, error: Error) -> Error {
        tracing::warn!(%error, "something held or sent did not get through, the access is given up");
        self.held.clear();
        // It is known now that nobody will confirm it.
        self.unconfirmed = false;
        self.control.lose_screen();
        self.control.leave_unreleased();
        self.control.stop();
        error
    }
}

fn may_act(control: &Control, turn: Turn, hold: &HoldCheck) -> Result<(), Error> {
    control.may_act(turn)?;
    if hold.is_held() {
        return Err(Error::Paused);
    }
    Ok(())
}

#[cfg(test)]
#[path = "series_tests.rs"]
mod tests;
