//! Opens a program by the name its desktop entry has.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::error::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Program {
    /// In every language, the plain one first.
    names: Vec<String>,
    command: Vec<String>,
    directory: Option<String>,
}

pub(crate) fn open(name: &str) -> Result<(), Error> {
    let program = find(&installed(&folders()), name)?;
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

fn installed(folders: &[PathBuf]) -> Vec<Program> {
    let mut seen = HashSet::new();
    let mut programs = Vec::new();
    for folder in folders {
        let mut files = Vec::new();
        collect(folder, "", 0, &mut files);
        files.sort();
        for (id, path) in files {
            // An entry hides those with the same id further back, even if it only says that the program is hidden.
            if seen.insert(id)
                && let Ok(text) = fs::read_to_string(path)
            {
                programs.extend(read(&text));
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
fn read(text: &str) -> Option<Program> {
    let lines = text
        .lines()
        .skip_while(|line| line.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim(), value.trim()));
    let (mut names, mut command, mut directory) = (Vec::new(), None, None);
    for (key, value) in lines {
        match key {
            "Name" => names.insert(0, unescaped(value)),
            "Type" if value != "Application" => return None,
            "NoDisplay" | "Hidden" | "Terminal" if value == "true" => return None,
            "Exec" => command = Some(words(&unescaped(value))?),
            "Path" if !value.is_empty() => directory = Some(unescaped(value)),
            _ if key.starts_with("Name[") => names.push(unescaped(value)),
            _ => {}
        }
    }
    Some(Program {
        names,
        command: command.filter(|command| !command.is_empty())?,
        directory,
    })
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

/// Splits a command as the Desktop Entry Specification has it. The places for files and the like stay empty.
fn words(command: &str) -> Option<Vec<String>> {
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
                _ => continue,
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
            if named && !found.iter().any(|other| other.command == program.command) {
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
