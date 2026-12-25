//! What can go wrong, by names a caller can pass on.

use thiserror::Error as ThisError;

/// Why the screen could not be read or operated.
#[derive(Debug, Clone, PartialEq, Eq, ThisError)]
#[non_exhaustive]
pub enum Error {
    /// This device cannot do it.
    #[error("not possible on this device: {reason}")]
    Unsupported {
        /// Why not, for the user.
        reason: String,
    },
    /// The system wants a permission first.
    #[error("the system does not allow {what} yet: {how}")]
    PermissionMissing {
        /// The permission that is missing.
        what: String,
        /// How the user grants it.
        how: String,
    },
    /// The user said no in the system's dialog.
    #[error("the user refused in the system's dialog")]
    Refused,
    /// Another session has this device.
    #[error("another session operates this device")]
    Busy,
    /// The session is paused.
    #[error("the session is paused")]
    Paused,
    /// The session has ended.
    #[error("the session has ended")]
    Stopped,
    /// A step with a position came without the picture it belongs to.
    #[error("a position needs the picture it was read from")]
    PictureRequired,
    /// The screen no longer looks as in the picture.
    #[error("the screen no longer looks like the picture")]
    PictureOutdated,
    /// The pointer did not arrive, so nothing was pressed.
    #[error("the pointer did not reach the position")]
    PointerNotThere,
    /// The element no longer exists, or is something else by now.
    #[error("the element no longer exists or has another name now. List the elements again")]
    ElementGone,
    /// No program, or more than one, has this name.
    #[error("no single program is called {name:?}{}", list(.matches))]
    ProgramNotFound {
        /// The name that was asked for.
        name: String,
        /// The programs that would fit, if there are several.
        matches: Vec<String>,
    },
    /// The step itself makes no sense.
    #[error("invalid step: {what}")]
    InvalidStep {
        /// What is wrong with it.
        what: String,
    },
    /// The system reported an error.
    #[error("the system reported: {0}")]
    System(String),
}

impl Error {
    /// The name of the error, the same in every version and language.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsupported { .. } => "unsupported",
            Self::PermissionMissing { .. } => "permission_missing",
            Self::Refused => "refused",
            Self::Busy => "busy",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
            Self::PictureRequired => "picture_required",
            Self::PictureOutdated => "picture_outdated",
            Self::PointerNotThere => "pointer_not_there",
            Self::ElementGone => "element_gone",
            Self::ProgramNotFound { .. } => "program_not_found",
            Self::InvalidStep { .. } => "invalid_step",
            Self::System(_) => "system",
        }
    }

    pub(crate) fn system(error: impl std::fmt::Display) -> Self {
        Self::System(error.to_string())
    }
}

fn list(matches: &[String]) -> String {
    if matches.is_empty() {
        String::new()
    } else {
        format!(", but there are {}", matches.join(", "))
    }
}
