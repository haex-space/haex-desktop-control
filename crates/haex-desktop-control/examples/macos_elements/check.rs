//! The check itself. Every part says what it saw when it fails.

use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use haex_desktop_control::{
    AccessOptions, Button, Element, ElementId, Error, Key, Look, LookResult, Point, Session,
    SessionOptions, Step, WindowId, system,
};

use objc2_foundation::{NSDate, NSRunLoop};

type Failure = Box<dyn std::error::Error>;
type Done = Result<String, Failure>;

const TEXT: &str = "Grüße, ß € 😀";
/// Long enough for a program to start on a slow Mac.
const OPENS: Duration = Duration::from_secs(20);

const PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>Haex page</title>
<label>Name <input id="name"></label><label>Secret <input type="password" value="hidden-word"></label>
<label><input type="checkbox"> Agree</label>
<button onclick="document.getElementById('out').textContent = 'Hello ' + document.getElementById('name').value">Greet</button>
<p id="out">Nothing yet</p><a href="#there">A link</a>
<div style="height:4000px"></div><button>Far below</button>"##;

fn say(what: &str, done: &Done) -> bool {
    match done {
        Ok(text) => println!("ok      {what}: {text}"),
        Err(error) => println!("FAILED  {what}: {error}"),
    }
    done.is_ok()
}

fn shown(all: &[Element]) -> String {
    let lines = all.iter().take(60).map(|one| {
        format!(
            "\n          {} {:?} = {:?} {:?} {}",
            one.role,
            one.name,
            one.value,
            one.actions,
            if one.position.is_some() {
                ""
            } else {
                "nowhere"
            }
        )
    });
    format!("{} elements{}", all.len(), lines.collect::<String>())
}

fn one<'a>(all: &'a [Element], role: &str, name: &str) -> Result<&'a Element, Failure> {
    let of_role = || all.iter().filter(|one| one.role == role);
    of_role()
        .find(|one| one.name == name)
        .or_else(|| of_role().find(|one| one.name.contains(name)))
        .ok_or_else(|| format!("no {role} {name:?} among {}", shown(all)).into())
}

/// Asks until it is there.
async fn window(session: &Session, title: &str) -> Result<WindowId, Failure> {
    let end = Instant::now() + OPENS;
    loop {
        let all = session.elements(None).await?;
        let windows: Vec<_> = all.into_iter().filter(|one| one.role == "window").collect();
        if let Some(found) = windows.iter().find(|one| one.name.contains(title)) {
            return Ok(found.window);
        }
        if Instant::now() >= end {
            return Err(format!("no window {title:?} among {}", shown(&windows)).into());
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

async fn list(session: &Session, window: WindowId) -> Result<(Vec<Element>, Duration), Failure> {
    let begun = Instant::now();
    let all = session.elements(Some(window)).await?;
    Ok((all, begun.elapsed()))
}

/// Asks until this one is there.
async fn list_with(
    session: &Session,
    window: WindowId,
    role: &str,
    name: &str,
) -> Result<Vec<Element>, Failure> {
    let end = Instant::now() + OPENS;
    loop {
        let (all, _) = list(session, window).await?;
        match one(&all, role, name) {
            Ok(_) => return Ok(all),
            Err(error) if Instant::now() >= end => return Err(error),
            Err(_) => tokio::time::sleep(Duration::from_millis(300)).await,
        }
    }
}

async fn act(session: &Session, step: Step) -> Result<Duration, Error> {
    let begun = Instant::now();
    match session.run(&[step], None).await.failed {
        Some(failed) => Err(failed.error),
        None => Ok(begun.elapsed()),
    }
}

async fn press(session: &Session, element: ElementId) -> Result<Duration, Error> {
    act(session, Step::PressElement { element }).await
}

async fn write(session: &Session, element: ElementId, text: &str) -> Result<Duration, Error> {
    let text = text.into();
    act(session, Step::SetElementText { element, text }).await
}

/// Ends with the check, whatever becomes of it.
struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn dialog(more: &str) -> Result<Program, Failure> {
    let script = format!(
        "display dialog \"Haex asks\" default answer \"old\" with title \"Haex dialog\" buttons {{\"No\", \"Yes\"}} {more}"
    );
    let child = Command::new("osascript")
        .args(["-e", &script])
        .stdout(Stdio::piped())
        .spawn()?;
    Ok(Program(child))
}

fn answer(mut program: Program) -> Result<String, Failure> {
    use std::io::Read;
    let end = Instant::now() + Duration::from_secs(5);
    while program.0.try_wait()?.is_none() {
        if Instant::now() >= end {
            return Err("the dialog is still open".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut said = String::new();
    if let Some(out) = &mut program.0.stdout {
        out.read_to_string(&mut said)?;
    }
    Ok(said.trim().into())
}

async fn a_dialog(session: &Session) -> Done {
    let program = dialog("")?;
    let window = window(session, "Haex dialog").await?;
    let (all, took) = list(session, window).await?;
    let field = one(&all, "text field", "")?;
    if field.value.as_deref() != Some("old") {
        return Err(format!("the field holds something else: {}", shown(&all)).into());
    }
    one(&all, "text", "Haex asks")?;
    let yes = one(&all, "button", "Yes")?.id;
    if one(&all, "button", "Yes")?.position.is_none() {
        return Err("the button has no position".into());
    }
    let wrote = write(session, field.id, TEXT).await?;
    let pressed = press(session, yes).await?;
    let said = answer(program)?;
    if !said.contains("button returned:Yes") || !said.contains(&format!("text returned:{TEXT}")) {
        return Err(format!("the dialog answered {said:?}").into());
    }
    match press(session, yes).await {
        Err(Error::ElementGone) => Ok(format!(
            "{} elements in {took:?}, written in {wrote:?}, pressed in {pressed:?}, gone afterwards",
            all.len()
        )),
        other => Err(format!("a button that is gone answered {other:?}").into()),
    }
}

async fn a_password(session: &Session) -> Done {
    let program = dialog("with hidden answer")?;
    let window = window(session, "Haex dialog").await?;
    let (all, _) = list(session, window).await?;
    let field = one(&all, "password field", "")?;
    // The dialog has "old" in it. It shows as dots.
    if !field.secret || all.iter().any(|one| one.value.is_some()) {
        return Err(format!("something of it is told: {}", shown(&all)).into());
    }
    write(session, field.id, TEXT).await?;
    press(session, one(&all, "button", "Yes")?.id).await?;
    let said = answer(program)?;
    if said.contains(&format!("text returned:{TEXT}")) {
        Ok("listed without what it holds, and written".into())
    } else {
        Err(format!("the dialog answered {said:?}").into())
    }
}

/// Does not wait: a program that asks something at its first start would hold it up.
fn open(program: &str, file: &std::path::Path) -> Result<Program, Failure> {
    let child = Command::new("open")
        .args(["-a", program])
        .arg(file)
        .spawn()?;
    Ok(Program(child))
}

/// Without the questions of a first start.
fn chrome(folder: &std::path::Path, file: &std::path::Path) -> Result<Program, Failure> {
    let child = Command::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome")
        .args([
            "--no-first-run",
            "--no-default-browser-check",
            "--use-mock-keychain",
        ])
        .arg(format!(
            "--user-data-dir={}",
            folder.join("chrome").display()
        ))
        .arg(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(Program(child))
}

/// Says what became of a text the program did not take, and what helps.
async fn not_taken(session: &Session, window: WindowId, field: ElementId, error: Error) -> Failure {
    let now = async || match list(session, window).await {
        Ok((all, _)) => all
            .into_iter()
            .find(|one| one.id == field)
            .map(|one| one.value),
        Err(_) => None,
    };
    tokio::time::sleep(Duration::from_secs(1)).await;
    let later = now().await;
    let pressed = press(session, field).await;
    let again = write(session, field, TEXT).await;
    let then = now().await;
    let text = Step::Type {
        text: "typed".into(),
    };
    let typed = act(session, text).await;
    let end = now().await;
    format!(
        "{error}; a second later {later:?}; pressed {pressed:?}, written again {again:?}: {then:?}; typed {typed:?}: {end:?}"
    )
    .into()
}

fn command(key: char) -> Step {
    Step::Keys {
        keys: vec![Key::Super, Key::Character(key)],
    }
}

async fn clipboard() -> Result<String, Failure> {
    tokio::time::sleep(Duration::from_millis(300)).await;
    let told = Command::new("pbpaste")
        .env("LANG", "en_US.UTF-8")
        .output()?;
    Ok(String::from_utf8_lossy(&told.stdout).into_owned())
}

async fn choose(session: &Session, window: WindowId, name: &str) -> Result<(), Failure> {
    let (all, _) = list(session, window).await?;
    press(session, one(&all, "menu item", "Edit")?.id).await?;
    let open = list_with(session, window, "menu item", name).await?;
    press(session, one(&open, "menu item", name)?.id).await?;
    Ok(())
}

/// Says whether the menu, the shortcut or the time between them was at fault.
async fn not_copied(session: &Session, window: WindowId, copied: &str) -> Failure {
    let mut told = format!("copied {copied:?} after the menu");
    if let Ok((all, _)) = list(session, window).await {
        let open = one(&all, "menu item", "Select All").is_ok();
        let field = one(&all, "text field", "").map(|one| one.value.clone());
        told += &format!("; menu still open: {open}, the field holds {field:?}");
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let later = act(session, command('c')).await;
    told += &format!("; a second later {later:?} {:?}", clipboard().await);
    let menu = choose(session, window, "Copy").await;
    told += &format!("; copied by the menu {menu:?} {:?}", clipboard().await);
    let _ = act(session, command('a')).await;
    let keys = act(session, command('c')).await;
    told += &format!("; selected by keys {keys:?} {:?}", clipboard().await);
    told.into()
}

/// The menu of the right button, and a key right after it.
async fn context_menu(session: &Session, window: WindowId) -> Result<Duration, Failure> {
    let (all, _) = list(session, window).await?;
    let field = one(&all, "text field", "")?;
    let at = field.position.ok_or("the field has no position")?;
    let look = Look {
        always: true,
        ..Look::default()
    };
    let LookResult::Picture(picture) = session.look(look).await? else {
        return Err("no picture".into());
    };
    let click = Step::Click {
        at: Point {
            x: at.x as u32,
            y: at.y as u32,
        },
        button: Button::Right,
        count: 1,
    };
    if let Some(failed) = session.run(&[click], Some(picture.id)).await.failed {
        return Err(failed.error.into());
    }
    let open = list_with(session, window, "menu item", "Paste").await?;
    let took = press(session, one(&open, "menu item", "Paste")?.id).await?;
    act(session, Step::Type { text: "!".into() }).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (now, _) = list(session, window).await?;
    let holds = one(&now, "text field", "")?.value.clone();
    if holds
        .as_ref()
        .is_some_and(|text| text.contains(&format!("{TEXT}!")))
    {
        Ok(took)
    } else {
        Err(format!("after the menu of the right button the field holds {holds:?}").into())
    }
}

async fn text_edit(session: &Session, folder: &std::path::Path) -> Done {
    let file = folder.join("haex-first.txt");
    let other = folder.join("haex-second.txt");
    std::fs::write(&file, "first")?;
    std::fs::write(&other, "second")?;
    let _first = open("TextEdit", &file)?;
    let first = window(session, "haex-first").await?;
    let _other = open("TextEdit", &other)?;
    let second = window(session, "haex-second").await?;
    // Windows are pressed to bring them to the front.
    let raised = press(session, ElementId(first.0)).await?;
    let (front, _) = {
        let begun = Instant::now();
        (session.elements(None).await?, begun.elapsed())
    };
    let front = front.iter().find(|one| one.role != "window");
    if front.map(|one| one.window) != Some(first) {
        return Err(format!("another window is in front than {first:?}: {front:?}").into());
    }
    let (all, took) = list(session, first).await?;
    let field = one(&all, "text field", "")?;
    write(session, field.id, TEXT).await?;
    let (now, _) = list(session, first).await?;
    if one(&now, "text field", "")?.value.as_deref() != Some(TEXT) {
        return Err(format!("the text is not there: {}", shown(&now)).into());
    }
    // A closed menu is not listed, an open one is.
    if one(&now, "menu item", "Select All").is_ok() {
        return Err(format!("a closed menu is listed: {}", shown(&now)).into());
    }
    let opened = press(session, one(&now, "menu item", "Edit")?.id).await?;
    let open = list_with(session, first, "menu item", "Select All").await?;
    let chosen = press(session, one(&open, "menu item", "Select All")?.id).await?;
    act(session, command('c')).await?;
    let copied = clipboard().await?;
    if copied != TEXT {
        return Err(not_copied(session, first, &copied).await);
    }
    let right = context_menu(session, first).await?;
    let (behind, _) = list(session, second).await?;
    if one(&behind, "text field", "")?.value.as_deref() != Some("second") {
        return Err(format!("the window behind tells something else: {}", shown(&behind)).into());
    }
    if behind.iter().any(|one| one.role == "menu item") {
        return Err(format!(
            "menus are listed with the window behind: {}",
            shown(&behind)
        )
        .into());
    }
    // The menu is closed by now, and another window could be in front.
    let entry = one(&open, "menu item", "Select All")?.id;
    let late = press(session, entry).await;
    if !matches!(late, Err(Error::ElementGone)) {
        return Err(format!("an entry of a closed menu answered {late:?}").into());
    }
    // What is typed after a field was pressed goes there, also if its window was behind.
    press(session, one(&behind, "text field", "")?.id).await?;
    act(session, Step::Type { text: "42".into() }).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (now, _) = list(session, second).await?;
    let typed = one(&now, "text field", "")?.value.clone();
    if !typed.as_ref().is_some_and(|text| text.contains("42")) {
        return Err(format!("the field of the window behind holds {typed:?}").into());
    }
    Ok(format!(
        "{} elements in {took:?}, to the front in {raised:?}, menu opened in {opened:?}, chosen in {chosen:?}, in the menu of the right button in {right:?}",
        all.len()
    ))
}

async fn a_page(session: &Session) -> Done {
    let window = window(session, "Haex page").await?;
    let all = list_with(session, window, "button", "Greet").await?;
    let (_, took) = list(session, window).await?;
    let text = format!("{all:?}");
    let told = all
        .iter()
        .any(|one| format!("{:?}{}", one.value, one.name).contains("hidden-word"));
    if told || text.contains("hidden-word") || !one(&all, "password field", "")?.secret {
        return Err(format!("the password is told: {}", shown(&all)).into());
    }
    let field = one(&all, "text field", "Name")?.id;
    if let Err(error) = write(session, field, TEXT).await {
        return Err(not_taken(session, window, field, error).await);
    }
    press(session, one(&all, "check box", "Agree")?.id).await?;
    press(session, one(&all, "button", "Greet")?.id).await?;
    let now = list_with(session, window, "text", &format!("Hello {TEXT}")).await?;
    if one(&now, "check box", "Agree")?.value.as_deref() != Some("on") {
        return Err(format!("the box is not on: {}", shown(&now)).into());
    }
    let far = one(&now, "button", "Far below").is_ok();
    Ok(format!(
        "{} elements in {took:?}, written, checked and pressed; what is scrolled away is listed: {far}",
        all.len()
    ))
}

/// Without their questions about what is not saved.
fn end(programs: &[&str]) {
    let _ = Command::new("killall").arg("-KILL").args(programs).status();
}

async fn all() -> Result<(), Failure> {
    let access = system()?.access(AccessOptions::default()).await?;
    let session = Session::start(access, SessionOptions::default()).await?;
    let folder = std::env::temp_dir().join(format!("haex-elements-{}", std::process::id()));
    std::fs::create_dir_all(&folder)?;
    let page = folder.join("haex-page.html");
    std::fs::write(&page, PAGE)?;
    let mut good = say("dialog", &a_dialog(&session).await);
    good &= say("password", &a_password(&session).await);
    good &= say("TextEdit", &text_edit(&session, &folder).await);
    let safari = open("Safari", &page)?;
    good &= say("Safari", &a_page(&session).await);
    drop(safari);
    // Its page has the same name.
    end(&["Safari", "TextEdit"]);
    let chrome = chrome(&folder, &page)?;
    good &= say("Chrome", &a_page(&session).await);
    let begun = Instant::now();
    let windows = session.elements(None).await?;
    let windows: Vec<_> = windows.iter().filter(|one| one.role == "window").collect();
    let names: Vec<_> = windows.iter().map(|one| &one.name).collect();
    println!("windows: {names:?} in {:?}", begun.elapsed());
    session.end().await;
    drop(chrome);
    // A browser may still write there.
    let _ = std::fs::remove_dir_all(&folder);
    if good {
        Ok(())
    } else {
        Err("not everything worked".into())
    }
}

pub(crate) fn main() -> Result<(), Failure> {
    let told = Command::new("sysctl")
        .args(["-n", "kern.hv_vmm_present"])
        .output()?;
    let asked = std::env::args().any(|one| one == "--in-a-virtual-machine");
    if !asked || told.stdout.trim_ascii() != b"1" {
        return Err("it opens and closes programs, so it runs only in a virtual machine".into());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let work =
        std::thread::spawn(move || runtime.block_on(all()).map_err(|error| error.to_string()));
    // Which key writes a character is told only on a main thread that takes such questions.
    while !work.is_finished() {
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.1);
        NSRunLoop::mainRunLoop().runUntilDate(&soon);
        std::thread::sleep(Duration::from_millis(5));
    }
    work.join().map_err(|_| "the check panicked")??;
    Ok(())
}
