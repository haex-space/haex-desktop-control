//! Seeing without operating: the screencast portal alone. No session of remote control, no way for input.

use std::sync::Arc;

use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use ashpd::zbus;
use futures_util::stream::BoxStream;
use futures_util::{FutureExt, StreamExt};
use tokio::sync::{mpsc, oneshot};

use super::Devices;
use super::portal::{
    Allowed, Order, lock_reports, refusal, screens_of, tells_the_pointer, watch_sharing,
};
use super::watch::Watch;
use crate::error::Error;
use crate::types::AccessOptions;

/// How long the portal may take to close a session. The system closes it anyway when the connection goes.
const CLOSING: std::time::Duration = std::time::Duration::from_secs(1);

/// Asks for the screen and keeps the access until `gone`, on the portal's own thread.
pub(super) async fn run(
    options: AccessOptions,
    watch: Arc<Watch>,
    inputs: mpsc::UnboundedReceiver<Order>,
    gone: oneshot::Receiver<()>,
    mut answer: oneshot::Sender<Result<Allowed, Error>>,
) {
    let opened = tokio::select! {
        opened = open(options) => opened,
        // Whoever asked gave up. The dialog goes with the connection.
        () = answer.closed() => return,
    };
    let (session, mut locks, allowed) = match opened {
        Ok(opened) => opened,
        Err(error) => return drop(answer.send(Err(error))),
    };
    // It may have been locked while the system asked the user.
    while let Some(Some(locked)) = locks.next().now_or_never() {
        watch.ends.locked(locked);
    }
    if answer.send(Ok(allowed)).is_ok() {
        tokio::select! {
            () = turn_away(inputs) => {}
            () = watch_sharing(&session, &mut locks, &watch) => {}
            _ = gone => {}
        }
    }
    let _ = tokio::time::timeout(CLOSING, session.close()).await;
}

/// Nothing is ever sent: there is no way to send it by.
async fn turn_away(mut inputs: mpsc::UnboundedReceiver<Order>) {
    while let Some(Order { input, taken, .. }) = inputs.recv().await {
        let _ = taken.send(match input {
            None => Ok(()),
            Some(_) => Err(Error::Unsupported {
                reason: "only seeing the screen was asked for".into(),
            }),
        });
    }
}

async fn open(
    options: AccessOptions,
) -> Result<(Session<Screencast>, BoxStream<'static, bool>, Allowed), Error> {
    // A connection of its own, as for operating.
    let connection = zbus::Connection::session().await.map_err(Error::system)?;
    let cast = Screencast::with_connection(connection)
        .await
        .map_err(refusal)?;
    tells_the_pointer(&cast).await?;
    let locks = lock_reports().await?;

    let session = cast
        .create_session(Default::default())
        .await
        .map_err(refusal)?;
    let sources = SelectSourcesOptions::default()
        .set_cursor_mode(CursorMode::METADATA)
        .set_sources(SourceType::MONITOR)
        .set_multiple(true)
        .set_persist_mode(PersistMode::ExplicitlyRevoked)
        .set_restore_token(options.restore_token.as_deref());
    cast.select_sources(&session, sources)
        .await
        .map_err(refusal)?
        .response()
        .map_err(refusal)?;
    let started = cast
        .start(&session, None, Default::default())
        .await
        .map_err(refusal)?
        .response()
        .map_err(refusal)?;
    let screens = screens_of(started.streams())?;
    let remote = cast
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(refusal)?;
    let allowed = Allowed {
        screens,
        devices: Devices::default(),
        remote,
        restore_token: started.restore_token().map(Into::into),
    };
    Ok((session, locks, allowed))
}
