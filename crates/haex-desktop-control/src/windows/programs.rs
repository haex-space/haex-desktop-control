//! Opens a program by the name it has in the start menu.

use super::sys;
use crate::backend::MayStart;
use crate::error::Error;
use crate::named::{Named, find, launch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Program {
    pub(super) names: Vec<String>,
    /// By this the system knows it.
    pub(super) id: String,
}

impl Named for Program {
    fn names(&self) -> &[String] {
        &self.names
    }

    fn same(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

pub(super) async fn open(name: &str, may_start: MayStart) -> Result<(), Error> {
    let wanted = name.to_owned();
    let search = move || find(&sys::programs()?, &wanted);
    launch(search, may_start, |program| sys::start(&program.id)).await
}
