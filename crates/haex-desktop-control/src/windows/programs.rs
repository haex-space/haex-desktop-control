//! Opens a program by the name it has in the start menu.

use super::sys;
use crate::backend::MayStart;
use crate::error::Error;
use crate::named::{Named, find};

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

/// Looking for it may take long, so it does not hold up the caller. Given up before it is found, nothing is opened.
pub(super) async fn open(name: &str, may_start: MayStart<'_>) -> Result<(), Error> {
    let wanted = name.to_owned();
    let program = on_own_thread(move || find(&sys::programs()?, &wanted)).await?;
    may_start()?;
    on_own_thread(move || sys::start(&program.id)).await
}

async fn on_own_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, Error> {
    let done = tokio::task::spawn_blocking(work);
    done.await.map_err(Error::system)?
}
