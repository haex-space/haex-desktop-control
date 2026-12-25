//! Opens a program by the name its desktop entry has.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::backend::MayStart;
use crate::error::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Program {
    /// In every language, the plain one first.
    names: Vec<String>,
    command: Vec<String>,
    directory: Option<String>,
}

/// Looking for it may take long, so it does not hold up the caller. Given up before it is found, nothing is opened.
pub(crate) async fn open(name: &str, may_start: MayStart<'_>) -> Result<(), Error> {
    let wanted = name.to_owned();
    let search = move || find(&installed(&folders(), &desktops()), &wanted);
    let program = tokio::task::spawn_blocking(search);
    let program = program.await.map_err(Error::system)??;
    may_start()?;
    start(&program)
}

fn start(program: &Program) -> Result<(), Error> {
    let (command, arguments) = program
        .command
        .split_first()
        .ok_or_else(|| Error::system("the desktop entry names no command"))?;
    let mut start = Command::new(command);
    start
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // It lives on when this program ends or is interrupted.
    std::os::unix::process::CommandExt::process_group(&mut start, 0);
    if let Some(directory) = &program.directory {
        start.current_dir(directory);
    }
    let mut child = start.spawn().map_err(Error::system)?;
    // Somebody has to wait for it, or it stays behind as a zombie.
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Where desktop entries are, the ones that win first.
fn folders() -> Vec<PathBuf> {
    let set = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let own = set("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| set("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    let shared =
        set("XDG_DATA_DIRS").unwrap_or_else(|| OsString::from("/usr/local/share:/usr/share"));
    own.into_iter()
        .chain(std::env::split_paths(&shared))
        .map(|folder| folder.join("applications"))
        .collect()
}

/// What the desktop calls itself, the most exact name first.
fn desktops() -> Vec<String> {
    let names = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
    let names = names.split(':').filter(|name| !name.is_empty());
    names.map(Into::into).collect()
}

fn installed(folders: &[PathBuf], desktops: &[String]) -> Vec<Program> {
    let mut seen = HashSet::new();
    let mut programs = Vec::new();
    for folder in folders {
        let mut files = Vec::new();
        collect(folder, "", 0, &mut files);
        files.sort();
        for (id, path) in files {
            // An entry hides those with the same id further back, even if it only says that the program is hidden.
            if seen.insert(id)
                && let Ok(text) = fs::read_to_string(&path)
            {
                programs.extend(read(&text, &path, desktops));
            }
        }
    }
    programs
}

/// A file in a folder below has the folder's name in its id.
fn collect(folder: &Path, prefix: &str, depth: usize, files: &mut Vec<(String, PathBuf)>) {
    for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        let id = format!("{prefix}{}", name.to_string_lossy());
        if path.is_dir() {
            if depth < 3 {
                collect(&path, &format!("{id}-"), depth + 1, files);
            }
        } else if id.ends_with(".desktop") {
            files.push((id, path));
        }
    }
}

/// Reads an entry. `None` for what a menu does not show either, and for programs that need a terminal.
fn read(text: &str, path: &Path, desktops: &[String]) -> Option<Program> {
    let lines = text
        .lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()));
    let (mut names, mut command, mut directory) = (Vec::new(), None, None);
    let (mut icon, mut only, mut never) = (None, None, None);
    for (key, value) in lines {
        match key {
            "Name" => names.insert(0, unescaped(value)),
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" | "Terminal" if value == "true" => return None,
            "Exec" => command = Some(unescaped(value)),
            "Icon" if !value.is_empty() => icon = Some(unescaped(value)),
            "OnlyShowIn" => only = Some(value),
            "NotShowIn" => never = Some(value),
            "Path" if !value.is_empty() => directory = Some(unescaped(value)),
            _ if key.starts_with("Name[") => names.push(unescaped(value)),
            _ => {}
        }
    }
    if !shown(desktops, only, never) {
        return None;
    }
    let codes = Codes {
        name: names.first()?,
        icon: icon.as_deref(),
        path: path.to_str()?,
    };
    let command = words(&command?, &codes)?;
    Some(Program {
        command: Some(command).filter(|command| !command.is_empty())?,
        names,
        directory,
    })
}

/// The first of the desktop's names that is in one of the lists decides.
fn shown(desktops: &[String], only: Option<&str>, never: Option<&str>) -> bool {
    let has = |list: Option<&str>, name: &str| {
        list.is_some_and(|list| list.split(';').any(|one| one == name))
    };
    for name in desktops {
        if has(only, name) {
            return true;
        }
        if has(never, name) {
            return false;
        }
    }
    only.is_none()
}

fn unescaped(value: &str) -> String {
    let mut text = String::new();
    let mut characters = value.chars();
    while let Some(character) = characters.next() {
        if character != '\\' {
            text.push(character);
            continue;
        }
        match characters.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') => text.push('\\'),
            // Not an escape of the value itself, but of the command inside it.
            Some(other) => text.extend(['\\', other]),
            None => text.push('\\'),
        }
    }
    text
}

/// What stands in a command for something of the entry itself.
struct Codes<'a> {
    name: &'a str,
    icon: Option<&'a str>,
    path: &'a str,
}

/// Splits a command as the Desktop Entry Specification has it. The places for files stay empty.
fn words(command: &str, codes: &Codes<'_>) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut characters = command.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            '\\' if quoted => word.get_or_insert_default().push(characters.next()?),
            ' ' | '\t' if !quoted => words.extend(word.take()),
            '%' if !quoted => match characters.next()? {
                '%' => word.get_or_insert_default().push('%'),
                'c' => word.get_or_insert_default().push_str(codes.name),
                'k' => word.get_or_insert_default().push_str(codes.path),
                'i' => {
                    let icon = codes.icon.map(|icon| ["--icon".into(), icon.into()]);
                    words.extend(icon.into_iter().flatten());
                }
                // Files and addresses, and what is no longer in use.
                'f' | 'F' | 'u' | 'U' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
                _ => return None,
            },
            character => word.get_or_insert_default().push(character),
        }
    }
    words.extend(word);
    (!quoted).then_some(words)
}

/// The one program with this name; else the one whose name contains it.
fn find(programs: &[Program], name: &str) -> Result<Program, Error> {
    let wanted = name.trim().to_lowercase();
    let with = |fits: &dyn Fn(&str) -> bool| -> Vec<&Program> {
        let mut found: Vec<&Program> = Vec::new();
        for program in programs {
            let named = program.names.iter().any(|name| fits(&name.to_lowercase()));
            // Some programs bring two entries that do the same.
            let same = |other: &&Program| {
                (&other.command, &other.directory) == (&program.command, &program.directory)
            };
            if named && !found.iter().any(same) {
                found.push(program);
            }
        }
        found
    };
    let mut found = with(&|name| name == wanted);
    if found.is_empty() && !wanted.is_empty() {
        found = with(&|name| name.contains(&wanted));
    }
    match found[..] {
        [program] => Ok(program.clone()),
        _ => Err(Error::ProgramNotFound {
            name: name.into(),
            matches: found
                .iter()
                .filter_map(|program| program.names.first().cloned())
                .collect(),
        }),
    }
}

#[cfg(test)]
#[path = "programs_tests.rs"]
mod tests;
