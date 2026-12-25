//! The portal: asks the user, takes the input, says when the sharing or the desktop session ends.
//!
//! It has a thread and a runtime of its own. A program that hangs must not keep a key from being released.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;

use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use ashpd::zbus;
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, select};
use tokio::sync::{mpsc, oneshot};

use super::direct::{Direct, Input};
use super::watch::Watch;
use super::{Devices, Place, Shared};
use crate::error::Error;
use crate::types::AccessOptions;

/// How long the portal may take to close a session. The system closes it anyway when the connection goes.
const CLOSING: Duration = Duration::from_secs(1);

/// What the user allowed.
pub(super) struct Allowed {
    pub(super) screens: Vec<Shared>,
    pub(super) devices: Devices,
    pub(super) remote: OwnedFd,
    pub(super) restore_token: Option<String>,
}

/// Dropping it closes the portal's session, even while a call hangs.
pub(super) struct Portal {
    inputs: mpsc::UnboundedSender<(Input, oneshot::Sender<Result<(), Error>>)>,
    _alive: oneshot::Sender<()>,
}

impl Portal {
    pub(super) async fn open(
        options: AccessOptions,
        watch: Arc<Watch>,
    ) -> Result<(Self, Allowed), Error> {
        let (inputs, received) = mpsc::unbounded_channel();
        let (alive, gone) = oneshot::channel();
        let (answer, answered) = oneshot::channel();
        on_own_thread(move || async move {
            let mut answer: oneshot::Sender<Result<Allowed, Error>> = answer;
            let opened = tokio::select! {
                opened = Desk::open(options) => opened,
                // Whoever asked gave up. The dialog goes with the connection.
                () = answer.closed() => return,
            };
            let (mut desk, allowed) = match opened {
                Ok(opened) => opened,
                Err(error) => return drop(answer.send(Err(error))),
            };
            if answer.send(Ok(allowed)).is_ok() {
                let Desk {
                    direct, session, ..
                } = &mut desk;
                tokio::select! {
                    ended = serve(direct, received) => if ended.is_err() {
                        watch.sharing_ended();
                    },
                    () = watch_sharing(session, &watch) => {}
                    _ = gone => {}
                }
            }
            let _ = tokio::time::timeout(CLOSING, desk.session.close()).await;
        })?;
        let allowed = answered
            .await
            .unwrap_or_else(|_| Err(Error::system("the portal's thread ended")))?;
        Ok((
            Self {
                inputs,
                _alive: alive,
            },
            allowed,
        ))
    }

    /// Returns when the system has taken the input.
    pub(super) async fn send(&self, input: Input) -> Result<(), Error> {
        let ended = || Error::system("the system ended the access");
        let (taken, answer) = oneshot::channel();
        self.inputs.send((input, taken)).map_err(|_| ended())?;
        answer.await.unwrap_or_else(|_| Err(ended()))
    }
}

/// What the portal could offer, without asking the user.
pub(super) async fn abilities() -> Result<Devices, Error> {
    let (answer, answered) = oneshot::channel();
    on_own_thread(move || async move {
        let _ = answer.send(offered().await);
    })?;
    answered
        .await
        .unwrap_or_else(|_| Err(Error::system("the portal's thread ended")))
}

async fn offered() -> Result<Devices, Error> {
    let connection = zbus::Connection::session().await.map_err(Error::system)?;
    let desktop = RemoteDesktop::with_connection(connection.clone())
        .await
        .map_err(refusal)?;
    let cast = Screencast::with_connection(connection)
        .await
        .map_err(refusal)?;
    tells_the_pointer(&cast).await?;
    takes_direct_input(&desktop)?;
    let devices = desktop.available_device_types().await.map_err(refusal)?;
    Ok(allowed_devices(devices))
}

fn on_own_thread<F: Future<Output = ()>>(
    work: impl FnOnce() -> F + Send + 'static,
) -> Result<(), Error> {
    std::thread::Builder::new()
        .name("haex-desktop-portal".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(work()),
                Err(error) => tracing::warn!(%error, "no runtime for the portal"),
            }
        })
        .map(drop)
        .map_err(Error::system)
}

/// Without it no click could be confirmed and the user's own movement would go unnoticed.
async fn tells_the_pointer(cast: &Screencast) -> Result<(), Error> {
    let modes = cast.available_cursor_modes().await.map_err(refusal)?;
    if modes.contains(CursorMode::METADATA) {
        return Ok(());
    }
    Err(Error::Unsupported {
        reason: "this desktop does not tell where the pointer is".into(),
    })
}

fn takes_direct_input(desktop: &RemoteDesktop) -> Result<(), Error> {
    if desktop.version() >= 2 {
        return Ok(());
    }
    Err(Error::Unsupported {
        reason: "this desktop's portal is too old for direct input".into(),
    })
}

fn allowed_devices(devices: DeviceType) -> Devices {
    Devices {
        pointer: devices.contains(DeviceType::POINTER),
        keyboard: devices.contains(DeviceType::KEYBOARD),
    }
}

fn refusal(error: ashpd::Error) -> Error {
    match error {
        ashpd::Error::Response(ResponseError::Cancelled) => Error::Refused,
        ashpd::Error::PortalNotFound(_) => Error::Unsupported {
            reason: "this desktop has no portal for remote control".into(),
        },
        error => Error::system(error),
    }
}

struct Desk {
    /// The session needs it.
    _desktop: RemoteDesktop,
    direct: Direct,
    session: Session<RemoteDesktop>,
}

impl Desk {
    async fn open(options: AccessOptions) -> Result<(Self, Allowed), Error> {
        // Not the connection `ashpd` shares between all: that one would end with the first thread that used it.
        let connection = zbus::Connection::session().await.map_err(Error::system)?;
        let desktop = RemoteDesktop::with_connection(connection.clone())
            .await
            .map_err(refusal)?;
        let cast = Screencast::with_connection(connection)
            .await
            .map_err(refusal)?;
        tells_the_pointer(&cast).await?;
        takes_direct_input(&desktop)?;

        let session = desktop
            .create_session(Default::default())
            .await
            .map_err(refusal)?;
        let devices = SelectDevicesOptions::default()
            .set_devices(DeviceType::KEYBOARD | DeviceType::POINTER)
            .set_persist_mode(PersistMode::ExplicitlyRevoked)
            .set_restore_token(options.restore_token.as_deref());
        desktop
            .select_devices(&session, devices)
            .await
            .map_err(refusal)?;
        let sources = SelectSourcesOptions::default()
            .set_cursor_mode(CursorMode::METADATA)
            .set_sources(SourceType::MONITOR)
            .set_multiple(true);
        cast.select_sources(&session, sources)
            .await
            .map_err(refusal)?;
        let started = desktop.start(&session, None, Default::default());
        let started = started
            .await
            .map_err(refusal)?
            .response()
            .map_err(refusal)?;

        let screens: Vec<Shared> = started
            .streams()
            .iter()
            .enumerate()
            .map(|(index, stream)| Shared {
                node: stream.pipe_wire_node_id(),
                name: format!("{}", index + 1),
                place: Place {
                    name: stream.mapping_id().map(Into::into),
                    position: stream.position(),
                    only: started.streams().len() == 1,
                },
            })
            .collect();
        if screens.is_empty() {
            return Err(Error::PermissionMissing {
                what: "seeing a screen".into(),
                how: "choose at least one screen in the system's dialog".into(),
            });
        }
        let remote = cast
            .open_pipe_wire_remote(&session, Default::default())
            .await
            .map_err(refusal)?;
        let socket = desktop
            .connect_to_eis(&session, Default::default())
            .await
            .map_err(refusal)?;
        let wanted = allowed_devices(started.devices());
        let direct = Direct::open(socket, wanted).await?;
        let offered = direct.devices();
        let allowed = Allowed {
            screens,
            devices: Devices {
                pointer: wanted.pointer && offered.pointer,
                keyboard: wanted.keyboard && offered.keyboard,
            },
            remote,
            restore_token: started.restore_token().map(Into::into),
        };
        let desk = Self {
            _desktop: desktop,
            direct,
            session,
        };
        Ok((desk, allowed))
    }
}

/// One after the other: a release never overtakes the press before it. An error means that the system ended the way in.
async fn serve(
    direct: &mut Direct,
    mut inputs: mpsc::UnboundedReceiver<(Input, oneshot::Sender<Result<(), Error>>)>,
) -> Result<(), Error> {
    loop {
        tokio::select! {
            heard = direct.next() => heard?,
            input = inputs.recv() => {
                let Some((input, taken)) = input else {
                    return Ok(());
                };
                let _ = taken.send(direct.input(input).await?);
            }
        }
    }
}

/// Returns when the sharing has ended.
async fn watch_sharing(session: &Session<RemoteDesktop>, watch: &Watch) {
    let mut locks = lock_reports().await.unwrap_or_else(|error| {
        tracing::warn!(%error, "a locked screen will not be noticed");
        futures_util::stream::pending().boxed()
    });
    let closed = async {
        match session.receive_closed().await {
            Ok(closed) => drop(std::pin::pin!(closed).next().await),
            Err(error) => {
                tracing::warn!(%error, "the end of the sharing is only seen in the stream");
                std::future::pending().await
            }
        }
    };
    let mut closed = std::pin::pin!(closed);
    loop {
        tokio::select! {
            () = &mut closed => return watch.sharing_ended(),
            Some(locked) = locks.next() => watch.locked(locked),
        }
    }
}

/// Whether the screen is locked, now and whenever it changes, by the word of the login service.
async fn lock_reports() -> Result<BoxStream<'static, bool>, zbus::Error> {
    const LOGIN: &str = "org.freedesktop.login1";
    let connection = zbus::Connection::system().await?;
    // The session this program belongs to, or the one its user looks at.
    let session = zbus::Proxy::new_owned(
        connection,
        LOGIN,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    let path: zbus::wire::OwnedObjectPath = session.call("GetSession", &("auto",)).await?;
    let connection = session.connection().clone();
    let session =
        zbus::Proxy::new_owned(connection, LOGIN, path, "org.freedesktop.login1.Session").await?;
    // Some desktops say it by the property, some only by the signals.
    let now = session.get_property::<bool>("LockedHint").await?;
    let now = futures_util::stream::iter([now]);
    let lock = session.receive_signal("Lock").await?.map(|_| true);
    let unlock = session.receive_signal("Unlock").await?.map(|_| false);
    let hint = session.receive_property_changed::<bool>("LockedHint").await;
    let hint = hint.filter_map(|change| async move { change.get().await.ok() });
    let changes = select(select(lock, unlock), hint);
    Ok(now.chain(changes).boxed())
}
