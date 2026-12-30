//! Operates elements where the system needs nothing else for it. Windows has its mouse to hold back.

#[cfg(target_os = "linux")]
use std::{sync::mpsc, time::Duration};

use super::{Desk, Elements, Go, Known, Placed};
use crate::backend::MayAct;
use crate::error::Error;
use crate::types::{ElementId, WindowId};

impl<D: Desk> Elements<D> {
    /// `what` gets a question to ask right before it does something, because all before that may take long.
    async fn operate<T: Send + 'static>(
        &self,
        may_act: MayAct,
        what: impl FnOnce(&mut Known<D>, Go) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let what = move |known: &mut Known<D>, waited_for: &dyn Fn() -> bool| {
            what(known, &|| {
                if waited_for() {
                    may_act()
                } else {
                    Err(Error::Stopped)
                }
            })
        };
        self.ask(what).await
    }

    /// Leaves the programs as they were. The thread goes with the program this library runs in, which may end right after this,
    /// so somebody has to wait for it. A program that hangs may keep the thread for longer than anybody should.
    #[cfg(target_os = "linux")]
    pub(crate) fn rest(&self, at_most: Duration) {
        let (tell, done) = mpsc::channel();
        let job = move |known: &mut Known<D>| {
            known.desk.rest();
            let _ = tell.send(());
        };
        if self.jobs.send(Box::new(job)).is_ok() {
            let _ = done.recv_timeout(at_most);
        }
    }

    pub(crate) async fn list(
        &self,
        window: Option<WindowId>,
        may_act: MayAct,
    ) -> Result<Vec<Placed>, Error> {
        self.operate(may_act, move |known, go| known.list(window, go))
            .await
    }

    pub(crate) async fn press(&self, element: ElementId, may_act: MayAct) -> Result<(), Error> {
        self.operate(may_act, move |known, go| known.press(element, go))
            .await
    }

    pub(crate) async fn set_text(
        &self,
        element: ElementId,
        text: &str,
        may_act: MayAct,
    ) -> Result<(), Error> {
        let text = text.to_owned();
        self.operate(may_act, move |known, go| known.set_text(element, &text, go))
            .await
    }
}
