//! The check itself. Every part says what it saw when it fails.

use std::process::{Command, Stdio};
use std::time::Duration;

use haex_desktop_control::{
    AccessOptions, Error, Key, Session, SessionOptions, Step, WindowId, system,
};

use super::ask::*;
use super::virtual_machine::in_a_virtual_machine;

const SECRET: &str = "hidden-word";

fn form() -> Result<Program, Failure> {
    let child = Command::new("zenity")
        .args(["--forms", "--title=Haex form", "--text=Haex asks"])
        .args(["--add-entry=Name", "--add-password=Secret"])
        .args(["--add-combo=Colour", "--combo-values=Red|Green"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("zenity does not start: {error}"))?;
    Ok(Program(child))
}

async fn text(session: &Session, window: WindowId) -> Done {
    let all = list_with(session, window, "text field", "Name").await?;
    let field = one(&all, "text field", "Name")?;
    let took = write(session, field.id, TEXT).await?;
    let (now, _) = list(session, window).await?;
    match one(&now, "text field", "Name")?.value.as_deref() {
        Some(TEXT) => Ok(format!("written in {took:?}")),
        other => Err(format!("the field has {other:?}").into()),
    }
}

async fn password(session: &Session, window: WindowId) -> Done {
    let (all, _) = list(session, window).await?;
    // GTK tells of this one that it is a password field only by what stands in it.
    let field =
        one(&all, "text field", "Secret").or_else(|_| one(&all, "password field", "Secret"))?;
    write(session, field.id, SECRET).await?;
    let (now, _) = list(session, window).await?;
    let field = one(&now, "password field", "Secret")?;
    let told = format!("{now:?}");
    if !field.secret || field.value.is_some() || told.contains(SECRET) || told.contains(['●', '•'])
    {
        return Err(format!("the password is told: {}", shown(&now)).into());
    }
    Ok("not told".into())
}

async fn choice(session: &Session, window: WindowId) -> Done {
    let (all, _) = list(session, window).await?;
    press(session, one(&all, "button", "Colour")?.id).await?;
    let all = list_with(session, window, "list item", "Green").await?;
    // GTK would mark it, but not take it.
    if all
        .iter()
        .any(|one| one.role == "list item" && !one.actions.is_empty())
    {
        return Err(format!("the entries can be pressed: {}", shown(&all)).into());
    }
    if !in_a_virtual_machine() {
        // Folds it again.
        press(session, one(&all, "button", "Colour")?.id).await?;
        return Ok("unfolded. Without a virtual machine nothing is chosen".into());
    }
    for key in [Key::Down, Key::Enter] {
        act(session, Step::Keys { keys: vec![key] }).await?;
    }
    Ok("unfolded, and chosen with the keys".into())
}

async fn closing(session: &Session, window: WindowId, form: Program) -> Done {
    let (all, _) = list(session, window).await?;
    let button = one(&all, "button", "OK")?.id;
    press(session, button).await?;
    let said = answer(form)?;
    // Without the keys it stays with what the form chose by itself.
    let colours: &[&str] = if in_a_virtual_machine() {
        &["Green"]
    } else {
        &["", "Red"]
    };
    if !colours
        .iter()
        .any(|colour| said == format!("{TEXT}|{SECRET}|{colour}"))
    {
        return Err(format!("the form said {said:?}").into());
    }
    match press(session, button).await {
        Err(Error::ElementGone) => {}
        other => return Err(format!("a press after the end gave {other:?}").into()),
    }
    match session.elements(Some(window)).await {
        Err(Error::ElementGone) => Ok("the form took everything, and is known to be gone".into()),
        other => Err(format!("a list after the end gave {other:?}").into()),
    }
}

async fn check() -> Result<bool, Failure> {
    let access = system()?.access(AccessOptions::default()).await?;
    let abilities = access.abilities();
    println!("abilities: {abilities:?}");
    if !abilities.elements {
        return Err("this system has no elements".into());
    }
    let session = Session::start(access, SessionOptions::default()).await?;
    let form = form()?;
    let window = window(&session, "Haex form").await?;
    let mut fine = say("text", &text(&session, window).await);
    fine &= say("password", &password(&session, window).await);
    fine &= say("choice", &choice(&session, window).await);
    let (all, took) = list(&session, window).await?;
    println!("listed in {took:?}: {}", shown(&all));
    fine &= say("closing", &closing(&session, window, form).await);
    session.end().await;
    Ok(fine)
}

pub fn main() -> Result<(), Failure> {
    let runtime = tokio::runtime::Runtime::new()?;
    let fine = runtime.block_on(check())?;
    runtime.shutdown_timeout(Duration::from_secs(1));
    if fine {
        Ok(())
    } else {
        Err("something failed".into())
    }
}
