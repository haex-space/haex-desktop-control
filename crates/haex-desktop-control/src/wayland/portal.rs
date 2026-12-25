//! The portal: asks the user, takes the input, says when the sharing or the desktop session ends.
//!
//! It has a thread and a runtime of its own. A program that hangs must not keep a key from being released.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use ashpd::zbus;
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, select};
use tokio::sync::{mpsc, oneshot};

use super::watch::Watch;
use super::{Devices, Shared};
use crate::backend::Press;
use crate::error::Error;
use crate::types::{AccessOptions, Button};

/// How long the portal may take to close a session. The system closes it anyway when the connection goes.
const CLOSING: Duration = Duration::from_secs(1);

pub(super) enum Input {
    Move { node: u32, x: f64, y: f64 },
    Button(Button, Press),
    Scroll { right: i32, down: i32 },
    Key(i32, Press),
}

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
        on_own_thread(async move {
            let mut answer: oneshot::Sender<Result<Allowed, Error>> = answer;
            let opened = tokio::select! {
                opened = Desk::open(options) => opened,
                // Whoever asked gave up. The dialog goes with the connection.
                () = answer.closed() => return,
            };
            let (desk, allowed) = match opened {
                Ok(opened) => opened,
                Err(error) => return drop(answer.send(Err(error))),
            };
            if answer.send(Ok(allowed)).is_ok() {
                tokio::select! {
                    () = desk.serve(received) => {}
                    () = desk.watch(&watch) => {}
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
    on_own_thread(async move {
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
    let devices = desktop.available_device_types().await.map_err(refusal)?;
    Ok(allowed_devices(devices))
}

fn on_own_thread(work: impl Future<Output = ()> + Send + 'static) -> Result<(), Error> {
    std::thread::Builder::new()
        .name("haex-desktop-portal".into())
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match runtime {
                Ok(runtime) => runtime.block_on(work),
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
    desktop: RemoteDesktop,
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
                size: stream
                    .size()
                    .filter(|(width, height)| *width > 0 && *height > 0),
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
        let allowed = Allowed {
            screens,
            devices: allowed_devices(started.devices()),
            remote,
            restore_token: started.restore_token().map(Into::into),
        };
        Ok((Self { desktop, session }, allowed))
    }

    /// One after the other: a release never overtakes the press before it.
    async fn serve(
        &self,
        mut inputs: mpsc::UnboundedReceiver<(Input, oneshot::Sender<Result<(), Error>>)>,
    ) {
        while let Some((input, taken)) = inputs.recv().await {
            let _ = taken.send(self.input(input).await.map_err(refusal));
        }
    }

    async fn input(&self, input: Input) -> Result<(), ashpd::Error> {
        let (desktop, session) = (&self.desktop, &self.session);
        let state = |press| match press {
            Press::Down => KeyState::Pressed,
            Press::Up => KeyState::Released,
        };
        match input {
            Input::Move { node, x, y } => {
                let options = Default::default();
                desktop
                    .notify_pointer_motion_absolute(session, node, x, y, options)
                    .await
            }
            Input::Button(button, press) => {
                // BTN_LEFT, BTN_RIGHT and BTN_MIDDLE of the kernel.
                let code = match button {
                    Button::Left => 0x110,
                    Button::Right => 0x111,
                    Button::Middle => 0x112,
                };
                desktop
                    .notify_pointer_button(session, code, state(press), Default::default())
                    .await
            }
            Input::Scroll { right, down } => {
                for (axis, steps) in [(Axis::Vertical, down), (Axis::Horizontal, right)] {
                    if steps != 0 {
                        desktop
                            .notify_pointer_axis_discrete(session, axis, steps, Default::default())
                            .await?;
                    }
                }
                Ok(())
            }
            Input::Key(symbol, press) => {
                desktop
                    .notify_keyboard_keysym(session, symbol, state(press), Default::default())
                    .await
            }
        }
    }

    /// Returns when the sharing has ended.
    async fn watch(&self, watch: &Watch) {
        let mut locks = lock_reports().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "a locked screen will not be noticed");
            futures_util::stream::pending().boxed()
        });
        let closed = async {
            match self.session.receive_closed().await {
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
