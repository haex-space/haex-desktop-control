//! Finds the program that is meant by a name.

use crate::error::Error;

/// A program as the system lists it.
pub(crate) trait Named {
    /// In every language, the plain one first.
    fn names(&self) -> &[String];
    /// Some programs bring two entries that do the same.
    fn same(&self, other: &Self) -> bool;
}

/// The one program with this name; else the one whose name contains it.
pub(crate) fn find<P: Named + Clone>(programs: &[P], name: &str) -> Result<P, Error> {
    let wanted = name.trim().to_lowercase();
    let with = |fits: &dyn Fn(&str) -> bool| -> Vec<&P> {
        let mut found: Vec<&P> = Vec::new();
        for program in programs {
            let named = program
                .names()
                .iter()
                .any(|name| fits(&name.to_lowercase()));
            if named && !found.iter().any(|other| other.same(program)) {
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
                .filter_map(|program| program.names().first().cloned())
                .collect(),
        }),
    }
}
