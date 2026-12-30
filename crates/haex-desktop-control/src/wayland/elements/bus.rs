//! The bus on which programs answer assistive tools, and the switch that makes them answer.

use std::time::Duration;

use ashpd::zbus;
use ashpd::zbus::zvariant::{DynamicType, Type};
use ashpd::zbus::{DBusError, OwnedObjectPath, OwnedVariant, Variant};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::Error;

/// How long a program may take to answer one question. One that hangs would hold up the thread for longer.
const PATIENCE: Duration = Duration::from_secs(2);

const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// Stands for no element.
const NOTHING: &str = "/org/a11y/atspi/null";
/// Any event will do. This one is rare, and nothing asks the bus to deliver it here.
const EVENT: &str = "window:activate";

pub(super) const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
pub(super) const ACTION: &str = "org.a11y.atspi.Action";
pub(super) const APPLICATION: &str = "org.a11y.atspi.Application";
pub(super) const COMPONENT: &str = "org.a11y.atspi.Component";
pub(super) const EDITABLE: &str = "org.a11y.atspi.EditableText";
pub(super) const TEXT: &str = "org.a11y.atspi.Text";
pub(super) const VALUE: &str = "org.a11y.atspi.Value";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const LAUNCHER: (&str, &str) = ("org.a11y.Bus", "/org/a11y/bus");
const STATUS: &str = "org.a11y.Status";

/// Names an element, a window or a program for the bus. The bus gives the name of a program to no other one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(in crate::wayland) struct Node {
    program: String,
    path: String,
}

/// As it comes over the bus: the program and the name it gave.
type Reference = (String, OwnedObjectPath);

impl Node {
    fn of((program, path): Reference) -> Option<Self> {
        let path = path.to_string();
        (!program.is_empty() && path != NOTHING).then_some(Self { program, path })
    }

    /// It holds all programs.
    pub(super) fn desktop() -> Self {
        Self {
            program: REGISTRY.into(),
            path: ROOT.into(),
        }
    }

    /// The one it is of.
    pub(super) fn program(&self) -> Self {
        Self {
            program: self.program.clone(),
            path: ROOT.into(),
        }
    }

    pub(super) fn is_of(&self, other: &Self) -> bool {
        self.program == other.program
    }
}

pub(super) struct Bus {
    session: zbus::Connection,
    programs: zbus::Connection,
    /// The switch was off before, also in the settings of the user.
    was_off: bool,
}

impl Bus {
    pub(super) async fn open() -> Result<Self, Error> {
        let opened = tokio::time::timeout(PATIENCE, Self::connect()).await;
        opened.unwrap_or_else(|_| Err(Error::system("the bus for assistive tools does not answer")))
    }

    async fn connect() -> Result<Self, Error> {
        let session = zbus::connection::Builder::session();
        let session = session.method_timeout(PATIENCE).build();
        let session = session.await.map_err(Error::system)?;
        let address: String = call(&session, LAUNCHER, "org.a11y.Bus", "GetAddress", &()).await?;
        let programs = zbus::connection::Builder::address(address.as_str())
            .method_timeout(PATIENCE)
            .build();
        Ok(Self {
            programs: programs.await.map_err(Error::system)?,
            session,
            was_off: false,
        })
    }

    async fn is_on(&self) -> bool {
        let on = (STATUS, "IsEnabled");
        let on: Result<OwnedVariant, _> =
            call(&self.session, LAUNCHER, PROPERTIES, "Get", &on).await;
        on.is_ok_and(|on| bool::try_from(on).unwrap_or(false))
    }

    async fn switch(&self, on: bool) -> Result<(), Error> {
        let to = (STATUS, "IsEnabled", Variant::from(on));
        call(&self.session, LAUNCHER, PROPERTIES, "Set", &to).await
    }

    /// Whether the settings of the user want it on. Newer versions of the bus no longer go by them, but write them.
    async fn is_wanted(&self) -> bool {
        let portal = (
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
        );
        let settings = "org.freedesktop.portal.Settings";
        let which = ("org.gnome.desktop.interface", "toolkit-accessibility");
        let wanted = call::<_, OwnedVariant>(&self.session, portal, settings, "ReadOne", &which);
        let wanted = tokio::time::timeout(PATIENCE, wanted).await;
        wanted.is_ok_and(|wanted| wanted.is_ok_and(|on| bool::try_from(on).unwrap_or(false)))
    }

    /// Most programs tell nothing until a tool listens. True if they have to begin now.
    pub(super) async fn wake(&mut self) -> Result<bool, Error> {
        let was_on = self.is_on().await;
        // Once it was off, that stays so: a first try that failed halfway may have switched it on.
        self.was_off |= !was_on && !self.is_wanted().await;
        // From at-spi2-core 2.61 on it is on as long as somebody listens. Before that, it is a switch.
        let registry = (REGISTRY, "/org/a11y/atspi/registry");
        let event = (EVENT, Vec::<String>::new(), "");
        let listens: Result<(), Error> =
            call(&self.programs, registry, REGISTRY, "RegisterEvent", &event).await;
        if !self.is_on().await {
            self.switch(true).await?;
        }
        listens.map(|()| !was_on)
    }

    /// Leaves the switch as it was, unless another tool listens by now.
    pub(super) async fn sleep(&self) {
        if !self.was_off {
            return;
        }
        let registry = (REGISTRY, "/org/a11y/atspi/registry");
        let listeners = call::<_, Vec<(String, String)>>(
            &self.programs,
            registry,
            REGISTRY,
            "GetRegisteredEvents",
            &(),
        );
        let own = self.programs.unique_name().map(ToString::to_string);
        // Where nobody can tell whether a screen reader needs it, it stays on.
        let Ok(listeners) = listeners.await else {
            return;
        };
        if listeners.iter().all(|(who, _)| Some(who) == own.as_ref()) {
            let _ = self.switch(false).await;
        }
    }

    pub(super) async fn ask<B, T>(
        &self,
        node: &Node,
        interface: &str,
        method: &str,
        with: &B,
    ) -> Result<T, Error>
    where
        B: Serialize + DynamicType,
        T: DeserializeOwned + Type,
    {
        let to = (node.program.as_str(), node.path.as_str());
        call(&self.programs, to, interface, method, with).await
    }

    pub(super) async fn get<T: TryFrom<OwnedVariant>>(
        &self,
        node: &Node,
        interface: &str,
        what: &str,
    ) -> Result<T, Error> {
        let value: OwnedVariant = self
            .ask(node, PROPERTIES, "Get", &(interface, what))
            .await?;
        T::try_from(value).map_err(|_| Error::system("the program answered with another kind"))
    }

    pub(super) async fn name(&self, node: &Node) -> Result<String, Error> {
        self.get(node, ACCESSIBLE, "Name").await
    }

    /// One that takes long to answer is there.
    pub(super) async fn is_there(&self, node: &Node) -> bool {
        !matches!(self.name(node).await, Err(Error::ElementGone))
    }

    pub(super) async fn children(&self, node: &Node) -> Result<Vec<Node>, Error> {
        let all: Vec<Reference> = self.ask(node, ACCESSIBLE, "GetChildren", &()).await?;
        Ok(all.into_iter().filter_map(Node::of).collect())
    }

    /// One of them, by its place.
    pub(super) async fn child(&self, node: &Node, at: i32) -> Result<Option<Node>, Error> {
        let one = self.ask(node, ACCESSIBLE, "GetChildAtIndex", &at).await?;
        Ok(Node::of(one))
    }
}

async fn call<B, T>(
    connection: &zbus::Connection,
    (program, path): (&str, &str),
    interface: &str,
    method: &str,
    with: &B,
) -> Result<T, Error>
where
    B: Serialize + DynamicType,
    T: DeserializeOwned + Type,
{
    let answer = connection.call_method(Some(program), path, Some(interface), method, with);
    let answer = answer.await.map_err(failed)?;
    answer.body().deserialize().map_err(Error::system)
}

fn failed(error: zbus::Error) -> Error {
    let name = match &error {
        zbus::Error::MethodError(name, ..) => name.to_string(),
        zbus::Error::FDO(error) => error.name().to_string(),
        zbus::Error::InputOutput(io) if io.kind() == std::io::ErrorKind::TimedOut => {
            return Error::system(
                "the program did not answer in time. What was asked of it may still happen: look before doing it again",
            );
        }
        _ => String::new(),
    };
    match name.strip_prefix("org.freedesktop.DBus.Error.") {
        Some(
            "UnknownObject" | "UnknownMethod" | "UnknownInterface" | "ServiceUnknown"
            | "NameHasNoOwner"
            // The program ended before it answered.
            | "NoReply",
        ) => Error::ElementGone,
        _ => Error::system(error),
    }
}
