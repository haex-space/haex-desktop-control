//! Opens a program by the name the Finder shows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::sys;
use crate::backend::MayAct;
use crate::error::Error;
use crate::named::{Named, find, launch};

/// The Finder lies apart from all others.
const FINDER: &str = "/System/Library/CoreServices/Finder.app";
/// Where programs are, the ones that win first.
const FOLDERS: [&str; 2] = ["/Applications", "/System/Applications"];
/// Some makers have a folder for their programs, and there are the utilities.
const DEPTH: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Program {
    names: Vec<String>,
    path: PathBuf,
    /// Its path in the folder it was found in.
    inside: PathBuf,
}

impl Named for Program {
    fn names(&self) -> &[String] {
        &self.names
    }

    /// A copy at the same place of another folder. The first one wins.
    fn same(&self, other: &Self) -> bool {
        self.inside == other.inside
    }
}

pub(super) async fn open(name: &str, may_start: MayAct) -> Result<(), Error> {
    let wanted = name.to_owned();
    launch(move || find(&installed(), &wanted), may_start, start).await
}

fn installed() -> Vec<Program> {
    let own = std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Applications"));
    let finder = PathBuf::from(FINDER);
    let mut all: Vec<_> = program(finder.clone(), finder).into_iter().collect();
    for folder in own.into_iter().chain(FOLDERS.map(PathBuf::from)) {
        all.extend(programs(&folder));
    }
    all
}

fn programs(folder: &Path) -> Vec<Program> {
    let mut paths = Vec::new();
    search(folder, DEPTH, &mut paths);
    let paths = paths.into_iter();
    paths
        .filter_map(|path| {
            let inside = path.strip_prefix(folder).ok()?.to_owned();
            program(path, inside)
        })
        .collect()
}

fn search(folder: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        if path.extension().is_some_and(|end| end == "app") {
            found.push(path);
        } else if depth > 1 && path.is_dir() {
            search(&path, depth - 1, found);
        }
    }
}

/// By the name of its file and by the one in the language of the user.
fn program(path: PathBuf, inside: PathBuf) -> Option<Program> {
    let file = path.file_stem()?.to_str()?.to_owned();
    let shown = sys::shown_name(path.to_str()?);
    let shown = shown.strip_suffix(".app").unwrap_or(&shown).to_owned();
    Some(Program {
        names: vec![shown, file],
        path,
        inside,
    })
}

fn start(program: &Program) -> Result<(), Error> {
    let done = Command::new("/usr/bin/open")
        .arg(&program.path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .output()
        .map_err(Error::system)?;
    if done.status.success() {
        return Ok(());
    }
    Err(Error::system(String::from_utf8_lossy(&done.stderr).trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_programs_of_the_system_are_found() {
        let programs = installed();
        for name in ["Finder", "Calculator", "Terminal"] {
            assert!(find(&programs, name).is_ok(), "{name} in {programs:?}");
        }
    }

    #[test]
    fn of_two_copies_the_first_one_wins() {
        let root = std::env::temp_dir().join(format!("haex-programs-{}", std::process::id()));
        let [first, second] = ["first", "second"].map(|name| root.join(name));
        for folder in [&first, &second] {
            fs::create_dir_all(folder.join("Haex Copy.app")).expect("a folder");
        }
        // Not the same: these only have the same name.
        for maker in ["One", "Two"] {
            fs::create_dir_all(first.join(maker).join("Haex Remover.app")).expect("a folder");
        }
        let all = [programs(&first), programs(&second)].concat();
        let copy = find(&all, "Haex Copy");
        let remover = find(&all, "Haex Remover");
        let _ = fs::remove_dir_all(&root);
        assert_eq!(copy.expect("only one").path, first.join("Haex Copy.app"));
        assert!(
            matches!(&remover, Err(Error::ProgramNotFound { matches, .. }) if matches.len() == 2),
            "{remover:?}"
        );
    }
}
