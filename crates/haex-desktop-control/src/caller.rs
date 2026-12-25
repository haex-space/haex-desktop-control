//! Notices that nobody waits for a series any more: its future was dropped, or its program hangs.
//!
//! The worker wakes the waiting future from time to time. A program that still runs polls it, which counts as a sign of life.

use std::pin::pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Poll;
use std::time::{Duration, Instant};

use futures_util::task::AtomicWaker;
use tokio::sync::oneshot;

struct Pulse {
    waker: AtomicWaker,
    seen: Mutex<Instant>,
}

/// The caller's end.
pub(crate) struct Waiting<T> {
    answer: oneshot::Receiver<T>,
    pulse: Arc<Pulse>,
}

/// The worker's end.
pub(crate) struct Caller<T> {
    answer: oneshot::Sender<T>,
    pulse: Arc<Pulse>,
}

/// Why nobody waits any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gone {
    /// The caller gave up this call.
    Dropped,
    /// The caller gave no sign of life.
    Silent,
}

pub(crate) fn call<T>() -> (Caller<T>, Waiting<T>) {
    let (sender, receiver) = oneshot::channel();
    let pulse = Arc::new(Pulse {
        waker: AtomicWaker::new(),
        seen: Mutex::new(Instant::now()),
    });
    (
        Caller {
            answer: sender,
            pulse: pulse.clone(),
        },
        Waiting {
            answer: receiver,
            pulse,
        },
    )
}

impl<T> Waiting<T> {
    /// `None` if the worker is gone.
    pub(crate) async fn answer(self) -> Option<T> {
        let mut answer = pin!(self.answer);
        std::future::poll_fn(|context| {
            self.pulse.waker.register(context.waker());
            *self
                .pulse
                .seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Instant::now();
            match answer.as_mut().poll(context) {
                Poll::Ready(answer) => Poll::Ready(answer.ok()),
                Poll::Pending => Poll::Pending,
            }
        })
        .await
    }
}

impl<T> Caller<T> {
    pub(crate) fn answer(self, answer: T) {
        // A caller that gave up does not want it.
        let _ = self.answer.send(answer);
    }

    /// Returns when nobody waits any more.
    pub(crate) async fn gone(&mut self, patience: Duration) -> Gone {
        // The time in the queue does not count: nobody asked for a sign of life then.
        *self
            .pulse
            .seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Instant::now();
        let pulse = &self.pulse;
        let silent = async {
            loop {
                pulse.waker.wake();
                let asked = Instant::now();
                tokio::time::sleep(patience / 5).await;
                // Longer than that, this thread was held up itself and asked nobody meanwhile.
                let held_up = asked.elapsed().saturating_sub(patience / 5);
                let mut seen = pulse.seen.lock().unwrap_or_else(PoisonError::into_inner);
                *seen = (*seen + held_up).min(Instant::now());
                if seen.elapsed() >= patience {
                    return;
                }
            }
        };
        tokio::select! {
            () = self.answer.closed() => Gone::Dropped,
            () = silent => Gone::Silent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_worker_that_was_held_up_does_not_blame_the_caller() {
        let patience = Duration::from_millis(500);
        let (mut caller, waiting) = call::<()>();
        let waits = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread().build();
            runtime.expect("a runtime").block_on(waiting.answer())
        });
        let held_up = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            // Deliberately blocks the only thread of this runtime.
            std::thread::sleep(patience * 2);
            tokio::time::sleep(patience).await;
        };
        tokio::select! {
            gone = caller.gone(patience) => panic!("{gone:?}"),
            () = held_up => {}
        }
        caller.answer(());
        assert_eq!(waits.join().ok(), Some(Some(())));
    }

    #[tokio::test]
    async fn a_worker_that_is_held_up_again_and_again_still_notices_a_silent_caller() {
        let patience = Duration::from_millis(500);
        let (mut caller, _waiting) = call::<()>();
        let held_up = async {
            for _ in 0..20 {
                tokio::time::sleep(Duration::from_millis(20)).await;
                // Deliberately blocks the only thread of this runtime.
                std::thread::sleep(patience / 2);
            }
        };
        tokio::select! {
            gone = caller.gone(patience) => assert_eq!(gone, Gone::Silent),
            () = held_up => panic!("nobody noticed"),
        }
    }
}
