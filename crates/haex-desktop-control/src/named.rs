//! Finds the program that is meant by a name, and starts it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::backend::MayStart;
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

/// Settles between two threads whether something is started or given up. The first one decides, once.
#[derive(Clone, Default)]
struct Decision(Arc<AtomicBool>);

impl Decision {
    /// Whether this one was the first.
    fn take(&self) -> bool {
        !self.0.swap(true, Ordering::SeqCst)
    }
}

/// Gives up when it is dropped, unless it is decided already.
struct Call(Decision);

impl Drop for Call {
    fn drop(&mut self) {
        self.0.take();
    }
}

/// Finding and starting may both take long, so another thread does them. Given up before the start is decided, nothing is
/// started. Given up later, the program may still appear: the system cannot take a start back.
pub(crate) async fn launch<P: 'static>(
    find: impl FnOnce() -> Result<P, Error> + Send + 'static,
    may_start: MayStart,
    start: impl FnOnce(&P) -> Result<(), Error> + Send + 'static,
) -> Result<(), Error> {
    let decision = Decision::default();
    let _call = Call(decision.clone());
    let work = tokio::task::spawn_blocking(move || {
        let program = find()?;
        may_start()?;
        if !decision.take() {
            return Err(Error::Stopped);
        }
        start(&program)
    });
    work.await.map_err(Error::system)?
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    const SOON: Duration = Duration::from_millis(50);

    #[tokio::test]
    async fn a_start_that_waits_holds_up_nobody() {
        let (go_on, waits) = mpsc::channel::<()>();
        let start = move |_: &()| waits.recv().map_err(Error::system);
        let opened = launch(|| Ok(()), Box::new(|| Ok(())), start);
        // Fails to end if this thread is held up.
        assert!(tokio::time::timeout(SOON, opened).await.is_err());
        go_on.send(()).expect("it still waits");
    }

    #[tokio::test]
    async fn nothing_starts_after_it_was_given_up() {
        let (found, search) = mpsc::channel::<()>();
        let (started, starts) = mpsc::channel();
        let find = move || search.recv().map_err(Error::system);
        let start = move |(): &()| started.send(()).map_err(Error::system);
        let opened = launch(find, Box::new(|| Ok(())), start);
        assert!(tokio::time::timeout(SOON, opened).await.is_err());
        found.send(()).expect("it still searches");
        // The other end goes away without a word.
        let heard = tokio::task::spawn_blocking(move || starts.recv());
        assert!(heard.await.expect("it listens").is_err());
    }

    #[test]
    fn a_start_and_giving_up_exclude_each_other() {
        for _ in 0..1000 {
            let decision = Decision::default();
            let call = Call(decision.clone());
            let gives_up = std::thread::spawn(move || call.0.take());
            let starts = decision.take();
            assert_ne!(starts, gives_up.join().expect("it decides"));
        }
    }

    #[tokio::test]
    async fn nothing_starts_that_may_not() {
        let start = |(): &()| panic!("it started");
        let opened = launch(|| Ok(()), Box::new(|| Err(Error::Paused)), start).await;
        assert!(matches!(opened, Err(Error::Paused)));
    }
}
