//! A screen in memory, for tests: windows with fields, a pointer that can lose movements, and a user and a system that
//! interfere when the test says so.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;

use crate::backend::{Backend, MayAct, Press, Reports, Screen};
use crate::error::Error;
use crate::picture::Frame;
use crate::types::{
    Abilities, AccessOptions, Button, Element, ElementId, Key, Position, Region, ScreenId,
    ScreenInfo, WindowId,
};

/// The only screen.
pub const SCREEN: ScreenId = ScreenId(1);
/// Its width.
pub const WIDTH: u32 = 800;
/// Its height.
pub const HEIGHT: u32 = 600;

/// What reached the screen. Lost movements are not in it.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// The pointer moved there.
    Moved(f64, f64),
    /// A button.
    Button(Button, Press),
    /// A key.
    Key(Key, Press),
    /// A piece of text.
    Text(String),
    /// The wheel, right and down.
    Scrolled(i32, i32),
}

/// What a field is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(missing_docs)]
pub enum Kind {
    Button,
    Text,
    Password,
}

struct Field {
    id: ElementId,
    window: WindowId,
    kind: Kind,
    name: String,
    text: String,
    area: Region,
    clicks: usize,
}

type Interference = Box<dyn FnOnce(&StandIn) + Send>;

#[derive(Default)]
struct World {
    /// The next number for a window or a field. None is given twice.
    next: u64,
    /// The front one last.
    windows: Vec<(WindowId, String)>,
    /// Those of the front window last, so that they are painted and hit above the others.
    fields: Vec<Field>,
    programs: Vec<String>,
    focus: Option<ElementId>,
    pointer: (f64, f64),
    lose_moves: usize,
    held_buttons: HashSet<Button>,
    held_keys: HashSet<Key>,
    inputs: Vec<Input>,
    /// After how many inputs in all something happens.
    script: Vec<(usize, Interference)>,
    while_searching: Option<Interference>,
    background: u8,
    refuses: bool,
    hangs: bool,
    /// The only characters the keyboard writes, if it does not write all.
    keyboard: Option<String>,
    /// The system tells nothing any more, although it still takes input.
    silent: bool,
    reports: Option<Reports>,
    /// How many accesses were given out, and up to which one the sharing has ended.
    accesses: u64,
    ended: u64,
}

/// The device: hand it to a program as its [`Backend`], keep a clone to watch and to interfere.
#[derive(Clone, Default)]
pub struct StandIn {
    world: Arc<Mutex<World>>,
    /// Which access this is, if it is one.
    access: u64,
}

impl StandIn {
    /// An empty screen.
    pub fn new() -> Self {
        Self::default()
    }

    fn world(&self) -> MutexGuard<'_, World> {
        self.world.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Access without asking anyone.
    pub fn screen(&self) -> Box<dyn Screen> {
        let mut world = self.world();
        world.accesses += 1;
        Box::new(Self {
            world: self.world.clone(),
            access: world.accesses,
        })
    }

    /// Opens a window.
    pub fn add_window(&self, title: &str) -> WindowId {
        let mut world = self.world();
        let id = WindowId(world.number());
        world.windows.push((id, title.into()));
        id
    }

    /// Puts a field into a window, at this place of the screen.
    pub fn add_field(&self, window: WindowId, kind: Kind, name: &str, area: Region) -> ElementId {
        let mut world = self.world();
        let id = ElementId(world.number());
        world.fields.push(Field {
            id,
            window,
            kind,
            name: name.into(),
            text: String::new(),
            area,
            clicks: 0,
        });
        world.arrange();
        id
    }

    /// Installs a program. Opening it opens a window with its name.
    pub fn add_program(&self, name: &str) {
        self.world().programs.push(name.into());
    }

    /// Takes a field away.
    pub fn remove_field(&self, id: ElementId) {
        self.world().fields.retain(|field| field.id != id);
    }

    /// What a field holds.
    pub fn text(&self, id: ElementId) -> String {
        let world = self.world();
        let field = world.fields.iter().find(|field| field.id == id);
        field.map(|field| field.text.clone()).unwrap_or_default()
    }

    /// How often a field was clicked or pressed.
    pub fn clicks(&self, id: ElementId) -> usize {
        let world = self.world();
        let field = world.fields.iter().find(|field| field.id == id);
        field.map_or(0, |field| field.clicks)
    }

    /// The titles of all windows, the front one last.
    pub fn windows(&self) -> Vec<String> {
        let world = self.world();
        world
            .windows
            .iter()
            .map(|(_, title)| title.clone())
            .collect()
    }

    /// Everything that reached the screen so far.
    pub fn inputs(&self) -> Vec<Input> {
        self.world().inputs.clone()
    }

    /// Whether a key or button is down.
    pub fn holds_anything(&self) -> bool {
        let world = self.world();
        !world.held_buttons.is_empty() || !world.held_keys.is_empty()
    }

    /// The next movements do not arrive.
    pub fn lose_moves(&self, count: usize) {
        self.world().lose_moves = count;
    }

    /// Everything looks different from now on.
    pub fn repaint(&self) {
        let mut world = self.world();
        world.background = world.background.wrapping_add(100);
    }

    /// The user says no in the system's dialog.
    pub fn refuse_access(&self) {
        self.world().refuses = true;
    }

    /// The keyboard writes only these characters from now on, or all of them again.
    pub fn only_writes(&self, characters: Option<&str>) {
        self.world().keyboard = characters.map(Into::into);
    }

    /// The system no longer answers, or answers again.
    pub fn hang(&self, hangs: bool) {
        self.world().hangs = hangs;
    }

    /// The system no longer tells what becomes of the input it takes, which ends the sharing.
    pub fn fall_silent(&self) {
        self.world().silent = true;
        self.end_sharing();
    }

    /// The user moves the pointer.
    pub fn user_moves(&self, x: f64, y: f64) {
        self.world().pointer = (x, y);
        self.report(Reports::user_moved);
    }

    /// The screen is locked.
    pub fn lock_screen(&self) {
        self.report(Reports::screen_locked);
    }

    /// The user ends the sharing in the system's own sign. It ends every access given out so far.
    pub fn end_sharing(&self) {
        let reports = {
            let mut world = self.world();
            world.ended = world.accesses;
            // Together, so that it does not hit an access given out in between.
            world.reports.clone()
        };
        if let Some(reports) = reports {
            reports.sharing_ended();
        }
    }

    fn report(&self, what: impl FnOnce(&Reports)) {
        let reports = self.world().reports.clone();
        if let Some(reports) = reports {
            what(&reports);
        }
    }

    /// Something happens right after this many more inputs, before the next one.
    pub fn after_inputs(&self, count: usize, what: impl FnOnce(&Self) + Send + 'static) {
        let mut world = self.world();
        let at = world.inputs.len() + count;
        world.script.push((at, Box::new(what)));
    }

    fn meanwhile(&self) {
        let meanwhile = self.world().while_searching.take();
        if let Some(what) = meanwhile {
            what(self);
        }
    }

    /// Something happens while the next program, element or key is searched, before it is opened, operated or pressed.
    pub fn while_searching(&self, what: impl FnOnce(&Self) + Send + 'static) {
        self.world().while_searching = Some(Box::new(what));
    }

    async fn answer(&self) {
        if self.world().hangs {
            std::future::pending::<()>().await;
        }
    }

    fn take(&self, input: Input) {
        let due: Vec<Interference> = {
            let mut world = self.world();
            world.apply(&input);
            world.inputs.push(input);
            let count = world.inputs.len();
            let script = std::mem::take(&mut world.script);
            let (due, later) = script.into_iter().partition(|(at, _)| *at <= count);
            world.script = later;
            due.into_iter()
                .map(|(_, what): (_, Interference)| what)
                .collect()
        };
        for what in due {
            what(self);
        }
    }
}

impl World {
    fn arrange(&mut self) {
        let windows = &self.windows;
        self.fields
            .sort_by_key(|field| windows.iter().position(|(id, _)| *id == field.window));
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn apply(&mut self, input: &Input) {
        match *input {
            Input::Moved(x, y) => self.pointer = (x, y),
            Input::Button(button, Press::Down) => {
                self.held_buttons.insert(button);
            }
            Input::Button(button, Press::Up) => {
                let was_down = self.held_buttons.remove(&button);
                let (x, y) = self.pointer;
                let hit = self.fields.iter_mut().rev().find(|field| {
                    let area = field.area;
                    let inside = |at: f64, start: u32, size: u32| {
                        at >= f64::from(start) && at < f64::from(start + size)
                    };
                    inside(x, area.x, area.width) && inside(y, area.y, area.height)
                });
                if let Some(field) = hit.filter(|_| was_down) {
                    field.clicks += 1;
                    self.focus = Some(field.id);
                }
            }
            Input::Key(key, Press::Down) => {
                self.held_keys.insert(key);
                self.write(key);
            }
            Input::Key(key, Press::Up) => {
                self.held_keys.remove(&key);
            }
            Input::Text(ref text) => {
                for character in text.chars() {
                    self.write(Key::Character(character));
                }
            }
            Input::Scrolled(..) => {}
        }
    }

    fn write(&mut self, key: Key) {
        let shortcut = [Key::Control, Key::Alt, Key::Super];
        if shortcut.iter().any(|key| self.held_keys.contains(key)) {
            return;
        }
        let focus = self.focus;
        let field = self
            .fields
            .iter_mut()
            .find(|field| Some(field.id) == focus && field.kind != Kind::Button);
        if let Some(field) = field {
            match key {
                Key::Character(character) if self.held_keys.contains(&Key::Shift) => {
                    field.text.extend(character.to_uppercase());
                }
                Key::Character(character) => field.text.push(character),
                Key::Enter => field.text.push('\n'),
                Key::Backspace => drop(field.text.pop()),
                _ => {}
            }
        }
    }

    fn paint(&self) -> Result<Frame, Error> {
        let mut rgba: Vec<u8> = [self.background, 90, 120, 255].repeat((WIDTH * HEIGHT) as usize);
        for field in &self.fields {
            let area = field.area;
            let bar = area.x + (field.text.chars().count() as u32 * 6).min(area.width);
            for y in area.y..(area.y + area.height).min(HEIGHT) {
                for x in area.x..(area.x + area.width).min(WIDTH) {
                    let start = ((y * WIDTH + x) * 4) as usize;
                    let colour = if x < bar {
                        [20, 20, 20]
                    } else {
                        [240, 240, 240]
                    };
                    rgba[start..start + 3].copy_from_slice(&colour);
                }
            }
        }
        Frame::new(WIDTH, HEIGHT, rgba)
    }
}

#[async_trait]
impl Backend for StandIn {
    async fn abilities(&self) -> Abilities {
        Screen::abilities(self)
    }

    async fn access(&self, options: AccessOptions) -> Result<Box<dyn Screen>, Error> {
        if self.world().refuses {
            return Err(Error::Refused);
        }
        Ok(crate::view_only::as_asked(self.screen(), &options))
    }
}

#[async_trait]
impl Screen for StandIn {
    fn abilities(&self) -> Abilities {
        Abilities {
            picture: true,
            elements: true,
            element_positions: true,
            pointer: true,
            keyboard: true,
            open_program: true,
            notices_user: true,
        }
    }

    fn screens(&self) -> Vec<ScreenInfo> {
        vec![ScreenInfo {
            id: SCREEN,
            name: "Stand-in".into(),
            width: WIDTH,
            height: HEIGHT,
        }]
    }

    fn report_to(&mut self, reports: Reports) {
        let ended = {
            let mut world = self.world();
            world.reports = Some(reports.clone());
            self.access <= world.ended
        };
        if ended {
            reports.sharing_ended();
        }
    }

    async fn frame(&mut self, screen: ScreenId) -> Result<Frame, Error> {
        self.answer().await;
        if screen != SCREEN {
            return Err(Error::InvalidStep {
                what: format!("there is no screen {}", screen.0),
            });
        }
        self.world().paint()
    }

    async fn elements(
        &mut self,
        window: Option<WindowId>,
        _: MayAct,
    ) -> Result<Vec<Element>, Error> {
        self.answer().await;
        let world = self.world();
        let front = world.windows.last().map(|(id, _)| *id);
        let listed = world.windows.iter().filter(|_| window.is_none());
        let windows = listed.map(|(id, title)| Element {
            id: ElementId(id.0),
            window: *id,
            role: "window".into(),
            name: title.clone(),
            value: None,
            secret: false,
            actions: vec!["press".into()],
            position: None,
        });
        let fields = world.fields.iter();
        let fields = fields
            .filter(|field| window.or(front) == Some(field.window))
            .map(|field| Element {
                id: field.id,
                window: field.window,
                role: match field.kind {
                    Kind::Button => "button",
                    Kind::Text => "text field",
                    Kind::Password => "password field",
                }
                .into(),
                name: field.name.clone(),
                // As a careless system would do it: that the session drops it is what a test can see.
                value: (field.kind != Kind::Button).then(|| field.text.clone()),
                secret: field.kind == Kind::Password,
                actions: vec!["press".into()],
                position: Some(Position {
                    screen: SCREEN,
                    x: f64::from(field.area.x + field.area.width / 2),
                    y: f64::from(field.area.y + field.area.height / 2),
                }),
            });
        Ok(windows.chain(fields).collect())
    }

    async fn move_pointer(&mut self, to: Position) -> Result<(), Error> {
        self.answer().await;
        {
            let mut world = self.world();
            if world.lose_moves > 0 {
                world.lose_moves -= 1;
                return Ok(());
            }
        }
        self.take(Input::Moved(to.x, to.y));
        Ok(())
    }

    async fn pointer(&mut self) -> Result<Option<Position>, Error> {
        self.answer().await;
        let (x, y) = self.world().pointer;
        Ok(Some(Position {
            screen: SCREEN,
            x,
            y,
        }))
    }

    async fn button(&mut self, button: Button, press: Press) -> Result<(), Error> {
        self.answer().await;
        self.take(Input::Button(button, press));
        Ok(())
    }

    async fn scroll(&mut self, right: i32, down: i32) -> Result<(), Error> {
        self.answer().await;
        self.take(Input::Scrolled(right, down));
        Ok(())
    }

    async fn text_parts(&mut self, text: &str) -> Result<Vec<String>, Error> {
        self.answer().await;
        let world = self.world();
        let writes = |one| world.keyboard.as_ref().is_none_or(|all| all.contains(one));
        if text.chars().all(writes) {
            return Ok(vec![text.into()]);
        }
        Err(Error::InvalidStep {
            what: "the keyboard does not have every character of the text".into(),
        })
    }

    async fn type_text(&mut self, text: &str) -> Result<(), Error> {
        self.answer().await;
        self.take(Input::Text(text.into()));
        Ok(())
    }

    async fn find_key(&mut self, _: Key) -> Result<(), Error> {
        self.answer().await;
        self.meanwhile();
        Ok(())
    }

    async fn key(&mut self, key: Key, press: Press) -> Result<(), Error> {
        self.answer().await;
        self.take(Input::Key(key, press));
        Ok(())
    }

    async fn press_element(&mut self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        self.answer().await;
        self.meanwhile();
        may_act()?;
        let mut world = self.world();
        if let Some(at) = world.windows.iter().position(|(id, _)| id.0 == element.0) {
            let window = world.windows.remove(at);
            world.windows.push(window);
            world.arrange();
            return Ok(());
        }
        let field = world.fields.iter_mut().find(|field| field.id == element);
        let field = field.ok_or(Error::ElementGone)?;
        field.clicks += 1;
        world.focus = Some(element);
        Ok(())
    }

    async fn set_element_text(
        &mut self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        self.answer().await;
        self.meanwhile();
        may_act()?;
        let mut world = self.world();
        let field = world.fields.iter_mut().find(|field| field.id == element);
        field.ok_or(Error::ElementGone)?.text = text.into();
        Ok(())
    }

    async fn settled(&mut self) -> Result<(), Error> {
        self.answer().await;
        if self.world().silent {
            return Err(Error::system("nothing tells of the input"));
        }
        Ok(())
    }

    fn input_outlives_sharing(&self) -> bool {
        self.world().silent
    }

    async fn open_program(&mut self, name: &str, may_start: MayAct) -> Result<(), Error> {
        self.answer().await;
        self.meanwhile();
        let matches: Vec<String> = {
            let world = self.world();
            let programs = world.programs.iter();
            programs
                .filter(|program| *program == name)
                .cloned()
                .collect()
        };
        if matches.len() != 1 {
            return Err(Error::ProgramNotFound {
                name: name.into(),
                matches,
            });
        }
        may_start()?;
        self.add_window(name);
        Ok(())
    }
}
