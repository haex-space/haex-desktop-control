//! The portal: asks the user, takes the input, says when the sharing or the desktop session ends.
//!
//! It has a thread and a runtime of its own. A program that hangs must not keep a key from being released.

use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ashpd::desktop::remote_desktop::{DeviceType, RemoteDesktop, SelectDevicesOptions};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError, Session};
use ashpd::zbus;
use futures_util::stream::{BoxStream, select};
use futures_util::{FutureExt, Stream, StreamExt};
use tokio::sync::{mpsc, oneshot};

use super::direct::{Direct, Input};
use super::method::Method;
use super::watch::Watch;
use super::{Devices, Place, Shared};
use crate::error::Error;
use crate::types::{AccessOptions, Position};

/// How long the portal may take to close a session. The system closes it anyway when the connection goes.
const CLOSING: Duration = Duration::from_secs(1);

/// What the user allowed.
pub(super) struct Allowed {
    pub(super) screens: Vec<Shared>,
    pub(super) devices: Devices,
    pub(super) remote: OwnedFd,
    pub(super) restore_token: Option<String>,
}

struct Order {
    /// None only asks to be told when its turn has come.
    input: Option<Input>,
    /// Where a movement goes, in the pixels of its screen.
    to: Option<Position>,
    taken: oneshot::Sender<Result<(), Error>>,
}

/// Dropping it closes the portal's session, even while a call hangs.
pub(super) struct Portal {
    inputs: mpsc::UnboundedSender<Order>,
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
            // It may have been locked while the system asked the user.
            while let Some(Some(locked)) = desk.locks.next().now_or_never() {
                watch.ends.locked(locked);
            }
            if answer.send(Ok(allowed)).is_ok() {
                let Desk {
                    direct,
                    method,
                    session,
                    locks,
                    ..
                } = &mut desk;
                tokio::select! {
                    ended = serve(direct, method, received, &watch) => if ended.is_err() {
                        watch.ends.sharing_ended();
                    },
                    () = watch_sharing(session, locks, &watch) => {}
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

    /// Returns when the system has taken the input. Given up before its turn, only a release still goes out.
    pub(super) async fn send(&self, input: Input) -> Result<(), Error> {
        self.order(Some(input), None).await
    }

    /// Returns when every input before it was taken, also those nobody waits for.
    pub(super) async fn settled(&self) -> Result<(), Error> {
        self.order(None, None).await
    }

    /// The same for a movement, which is noted as the agent's.
    pub(super) async fn send_movement(&self, input: Input, to: Position) -> Result<(), Error> {
        self.order(Some(input), Some(to)).await
    }

    async fn order(&self, input: Option<Input>, to: Option<Position>) -> Result<(), Error> {
        let ended = || Error::system("the system ended the access");
        let (taken, answer) = oneshot::channel();
        let order = Order { input, to, taken };
        self.inputs.send(order).map_err(|_| ended())?;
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
    drop(lock_reports().await?);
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
    method: Method,
    session: Session<RemoteDesktop>,
    locks: BoxStream<'static, bool>,
}

impl Desk {
    async fn open(options: AccessOptions) -> Result<(Self, Allowed), Error> {
        // Not the connection `ashpd` shares between all: that one would end with the first thread that used it.
        let connection = zbus::Connection::session().await.map_err(Error::system)?;
        let method = Method::of(&connection).await;
        let desktop = RemoteDesktop::with_connection(connection.clone())
            .await
            .map_err(refusal)?;
        let cast = Screencast::with_connection(connection)
            .await
            .map_err(refusal)?;
        tells_the_pointer(&cast).await?;
        takes_direct_input(&desktop)?;
        let locks = lock_reports().await?;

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
            .map_err(refusal)?
            .response()
            .map_err(refusal)?;
        let sources = SelectSourcesOptions::default()
            .set_cursor_mode(CursorMode::METADATA)
            .set_sources(SourceType::MONITOR)
            .set_multiple(true);
        cast.select_sources(&session, sources)
            .await
            .map_err(refusal)?
            .response()
            .map_err(refusal)?;
        let started = desktop.start(&session, None, Default::default());
        let started = started
            .await
            .map_err(refusal)?
            .response()
            .map_err(refusal)?;

        let mut streams: Vec<_> = started.streams().iter().collect();
        // No system says which one is the main screen. It is usually the one at the origin.
        streams.sort_by_key(|stream| stream.position() != Some((0, 0)));
        let screens: Vec<Shared> = streams
            .into_iter()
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
            method,
            session,
            locks,
        };
        Ok((desk, allowed))
    }
}

/// One after the other: a release never overtakes the press before it. An error means that the system ended the way in.
async fn serve(
    direct: &mut Direct,
    method: &Method,
    mut inputs: mpsc::UnboundedReceiver<Order>,
    watch: &Watch,
) -> Result<(), Error> {
    loop {
        tokio::select! {
            heard = direct.next() => heard?,
            input = inputs.recv() => {
                let Some(Order { input, to, mut taken }) = input else {
                    return Ok(());
                };
                let Some(input) = input else {
                    let _ = taken.send(Ok(()));
                    continue;
                };
                // Nobody waits for it any more, for example after a stop. What is down must still come up.
                if taken.is_closed() && !input.releases() {
                    continue;
                }
                // Asked before every piece of a text.
                if matches!(input, Input::Split { .. }) && !direct.takes_text() && method.is_on().await {
                    let error = Error::InvalidStep {
                        what: "an input method is on, for example for Chinese, and would make another text of the keys: \
                               the user has to switch to a plain keyboard layout first"
                            .into(),
                    };
                    let _ = taken.send(Err(error));
                    continue;
                }
                if !input.releases() {
                    tokio::select! {
                        biased;
                        // A stop while it waits: nothing may follow.
                        () = taken.closed() => continue,
                        ready = direct.ready_for(&input) => ready?,
                    }
                }
                if let Some(to) = to {
                    watch.sent(Instant::now(), to);
                }
                let result = direct.input(input).await?;
                if to.is_some() && result.is_err() {
                    watch.withdrawn();
                }
                let _ = taken.send(result);
            }
        }
    }
}

/// Returns when the sharing has ended, or when a lock would go unnoticed from now on.
async fn watch_sharing(
    session: &Session<RemoteDesktop>,
    locks: &mut BoxStream<'static, bool>,
    watch: &Watch,
) {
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
            () = &mut closed => return watch.ends.sharing_ended(),
            locked = locks.next() => match locked {
                Some(locked) => watch.ends.locked(locked),
                None => {
                    tracing::warn!("the login service is gone, the access ends");
                    return watch.ends.sharing_ended();
                }
            },
        }
    }
}

/// Whether the screen is locked, now and whenever it changes. Without it an agent would go on at a locked screen.
async fn lock_reports() -> Result<BoxStream<'static, bool>, Error> {
    login_service().await.map_err(|error| Error::Unsupported {
        reason: format!("this system does not tell when the screen is locked: {error}"),
    })
}

async fn login_service() -> Result<BoxStream<'static, bool>, zbus::Error> {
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
    let connection = session.connection().clone();
    // Its signals would simply stay away if the service ended, and one that starts anew does not know this session.
    let bus = zbus::fdo::DBusProxy::new(&connection).await?;
    let owners = bus.receive_name_owner_changed_with_args(&[(0, LOGIN)]);
    let owners = owners.await?;
    let path: zbus::wire::OwnedObjectPath = session.call("GetSession", &("auto",)).await?;
    let owner = bus.get_name_owner(LOGIN.try_into()?).await?;
    let gone = owners.filter(move |change| {
        let same = change.args().is_ok_and(|args| {
            let new = args.new_owner().as_ref();
            new.is_some_and(|new| new.as_str() == owner.as_str())
        });
        std::future::ready(!same)
    });
    let gone = gone.into_future().map(drop);
    let session =
        zbus::Proxy::new_owned(connection, LOGIN, path, "org.freedesktop.login1.Session").await?;
    // Some desktops say it by the property, some only by the signals. The state is read last: a lock that comes meanwhile
    // is waiting behind it.
    let lock = session.receive_signal("Lock").await?.map(|_| true);
    let unlock = session.receive_signal("Unlock").await?.map(|_| false);
    let hint = session.receive_property_changed::<bool>("LockedHint").await;
    let hint = hint.filter_map(|change| async move { change.get().await.ok() });
    let now = session.get_property::<bool>("LockedHint").await?;
    let changes = select(select(lock, unlock), only_changes(now, hint));
    let now = futures_util::stream::iter([now]);
    Ok(now.chain(changes.take_until(gone)).boxed())
}

/// The property is also told when it stays the same. Where only the signals say that the screen is locked, that would undo them.
fn only_changes(mut last: bool, told: impl Stream<Item = bool>) -> impl Stream<Item = bool> {
    told.filter(move |now| std::future::ready(std::mem::replace(&mut last, *now) != *now))
}

#[cfg(test)]
mod tests {
    use super::super::direct::tests::{Got, System, connect, modifiers_told};
    use super::*;
    use crate::backend::Press;
    use crate::types::Key;

    #[tokio::test]
    async fn a_property_that_stays_the_same_says_nothing() {
        let told = futures_util::stream::iter([false, true, true, false]);
        let changes: Vec<bool> = only_changes(false, told).collect().await;
        assert_eq!(changes, [true, false]);
    }

    #[tokio::test]
    async fn what_nobody_waits_for_is_not_sent_but_a_release_is() {
        let (mut direct, got) = connect(System::default()).await;
        let (inputs, received) = mpsc::unbounded_channel();
        let order = |input: Option<Input>| {
            let (taken, answer) = oneshot::channel();
            let sent = inputs.send(Order {
                input,
                to: None,
                taken,
            });
            assert!(sent.is_ok());
            answer
        };
        let pressed = order(Some(Input::Key(Key::Control, Press::Down)));
        drop(order(Some(Input::Text("given up".into()))));
        drop(order(Some(Input::Key(Key::Control, Press::Up))));
        // This press never went out, so there is nothing to release either.
        drop(order(Some(Input::Key(Key::Escape, Press::Down))));
        let released = order(Some(Input::Key(Key::Escape, Press::Up)));
        let last = order(Some(Input::Text("last".into())));
        drop(inputs);
        let (watch, method) = (Watch::default(), Method::default());
        let served = serve(&mut direct, &method, received, &watch);
        let served = tokio::time::timeout(Duration::from_secs(5), served).await;
        served.expect("an end").expect("a connection");
        for answer in [pressed, released, last] {
            assert_eq!(answer.await, Ok(Ok(())));
        }
        let got: Vec<Got> = got.try_iter().collect();
        let expected = [
            Got::Key(29, true),
            Got::Key(29, false),
            Got::Text("last".into()),
        ];
        assert_eq!(got, expected);
    }

    #[tokio::test]
    async fn a_text_that_waits_for_the_users_control_does_not_follow_a_stop() {
        let system = System {
            text: false,
            control_held: true,
            ..System::default()
        };
        let (mut direct, got) = connect(system).await;
        modifiers_told(&mut direct).await;
        let (inputs, received) = mpsc::unbounded_channel();
        let order = |text: &str| {
            let (taken, answer) = oneshot::channel();
            let input = Some(Input::Text(text.into()));
            let to = None;
            assert!(inputs.send(Order { input, to, taken }).is_ok());
            answer
        };
        let stopped = order("s");
        let held = order("y");
        drop(inputs);
        let (watch, method) = (Watch::default(), Method::default());
        let begun = Instant::now();
        let stop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            drop(stopped);
        };
        let (served, ()) = tokio::join!(serve(&mut direct, &method, received, &watch), stop);
        served.expect("a connection");
        // The first one gave way at once, the second one waited as long as a text may.
        assert!(begun.elapsed() < Duration::from_millis(1900));
        let refused = held.await.expect("an answer");
        assert!(matches!(refused, Err(Error::InvalidStep { .. })));
        assert_eq!(got.try_iter().count(), 0);
    }

    #[tokio::test]
    async fn settled_comes_after_an_input_nobody_waits_for() {
        let (mut direct, got) = connect(System::default()).await;
        let (inputs, received) = mpsc::unbounded_channel();
        let (portal, _gone) = {
            let (alive, gone) = oneshot::channel();
            let portal = Portal {
                inputs,
                _alive: alive,
            };
            (portal, gone)
        };
        let (watch, method) = (Watch::default(), Method::default());
        let caller = async {
            let mut input = std::pin::pin!(portal.send(Input::Text("on its way".into())));
            // It is given up when the other side has begun with it, but not answered.
            let begun = futures_util::poll!(input.as_mut());
            assert!(begun.is_pending());
            tokio::task::yield_now().await;
            portal.settled().await.expect("the connection");
            got.try_recv().expect("the text is there");
        };
        let served = serve(&mut direct, &method, received, &watch);
        let both = async {
            tokio::select! {
                biased;
                () = caller => {}
                ended = served => panic!("{ended:?}"),
            }
        };
        let both = tokio::time::timeout(Duration::from_secs(5), both).await;
        both.expect("an end");
    }
}
