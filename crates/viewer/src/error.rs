//! Typed failures of the viewer: coordinate-mapping refusals and the loopback server's errors.
//!
//! Every refusal names what happened and what the caller may do next; nothing here publishes a
//! change (the viewer reads and selects, it never edits the project — AGENTS.md Rule 15).

use serde::{Deserialize, Serialize};

use effectcraft_contracts::error::ErrorCode;

/// Why a pointer could not be mapped back onto the composition from a presented frame (D02-03).
///
/// `OutsideFrame` is not an error: a point in the letterbox or off the presented picture maps to
/// `None` (the viewer shows nothing there). The other variants are typed refusals the caller
/// reports verbatim.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MapError {
    /// The transform cannot be inverted (a zero or non-finite scale, zoom or device pixel ratio).
    NonInvertible,
    /// The frame names another session or project generation: it was presented by a different
    /// `viewer.open` and must not be trusted for this session.
    WrongEpoch,
    /// The frame was presented at an older revision than the session now holds: the project moved
    /// on (an edit landed) and the picture under the pointer is stale. Re-render before picking.
    StalePlan,
    /// The frame's own geometry is degenerate (a zero display size), so no screen point lies on it.
    DegenerateFrame,
}

impl MapError {
    /// The shared contract error code this refusal answers with.
    pub fn code(self) -> ErrorCode {
        match self {
            MapError::NonInvertible => ErrorCode::UnsupportedMapping,
            MapError::WrongEpoch => ErrorCode::WrongEpoch,
            MapError::StalePlan => ErrorCode::StalePlan,
            MapError::DegenerateFrame => ErrorCode::InvalidValue,
        }
    }
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            MapError::NonInvertible => "the view transform is not invertible (zero or non-finite scale)",
            MapError::WrongEpoch => "the frame belongs to another session or project generation",
            MapError::StalePlan => "the frame is from an older revision than the session now holds",
            MapError::DegenerateFrame => "the presented frame has no display area",
        };
        f.write_str(s)
    }
}

impl std::error::Error for MapError {}

/// The loopback server's typed refusals (D02-01). Each names the route and the reason; a refused
/// request never reaches the session, so no project state changes (A08).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "kind", content = "detail")]
pub enum ServerError {
    /// The request's `Origin` is not on the allowlist (or missing where one is required).
    UnauthorizedOrigin,
    /// The request carries no bearer token, or one from another session.
    UnauthorizedToken,
    /// The request names a session, epoch or revision that does not match the live one.
    WrongSession,
    /// The route is not part of the viewer's narrow surface (no script, command or filesystem
    /// route exists; the viewer refuses anything outside `viewer.*`, `selection.*`).
    UnknownRoute,
    /// The request body is not the JSON the route expects.
    MalformedRequest,
    /// The route's arguments are present but not usable (a frame outside the comp, an empty pick).
    InvalidRequest,
    /// A coordinate mapping or pick refusal from the portable modules, reported verbatim.
    Map(MapError),
    /// The session refused the underlying operation.
    Engine(String),
}

impl ServerError {
    /// The HTTP status the loopback server answers this refusal with.
    pub fn status(&self) -> u16 {
        match self {
            ServerError::UnauthorizedOrigin | ServerError::UnauthorizedToken => 401,
            ServerError::WrongSession => 403,
            ServerError::UnknownRoute => 404,
            ServerError::MalformedRequest | ServerError::InvalidRequest => 400,
            ServerError::Map(MapError::WrongEpoch) | ServerError::Map(MapError::StalePlan) => 409,
            ServerError::Map(_) => 422,
            ServerError::Engine(_) => 500,
        }
    }
}

impl std::fmt::Display for ServerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServerError::UnauthorizedOrigin => f.write_str("the request Origin is not allowed"),
            ServerError::UnauthorizedToken => f.write_str("the request bears no valid session token"),
            ServerError::WrongSession => f.write_str("the request names another session, epoch or revision"),
            ServerError::UnknownRoute => f.write_str("the route is not part of the viewer surface"),
            ServerError::MalformedRequest => f.write_str("the request body is malformed"),
            ServerError::InvalidRequest => f.write_str("the request arguments are not usable"),
            ServerError::Map(m) => write!(f, "{m}"),
            ServerError::Engine(e) => write!(f, "the session refused: {e}"),
        }
    }
}

impl std::error::Error for ServerError {}

impl From<MapError> for ServerError {
    fn from(m: MapError) -> Self {
        ServerError::Map(m)
    }
}

/// The viewer crate's result alias.
pub type Result<T> = std::result::Result<T, ViewerError>;

/// A viewer operation failure: a coordinate refusal, a server refusal or an engine refusal, each
/// reported with its reason (AGENTS.md Rule 15 — never presented as success).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ViewerError {
    pub code: ErrorCode,
    pub message: String,
    /// Whether nothing was published (always true: the viewer reads and selects, never edits).
    pub nothing_published: bool,
}

impl ViewerError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self { code, message: message.into(), nothing_published: true }
    }
}

impl std::fmt::Display for ViewerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

impl std::error::Error for ViewerError {}

impl From<MapError> for ViewerError {
    fn from(m: MapError) -> Self {
        ViewerError::new(m.code(), m.to_string())
    }
}

impl From<ServerError> for ViewerError {
    fn from(e: ServerError) -> Self {
        let code = match &e {
            ServerError::UnauthorizedOrigin | ServerError::UnauthorizedToken => ErrorCode::PolicyRefused,
            ServerError::WrongSession => ErrorCode::WrongEpoch,
            ServerError::UnknownRoute => ErrorCode::UnsupportedValue,
            ServerError::MalformedRequest | ServerError::InvalidRequest => ErrorCode::InvalidValue,
            ServerError::Map(m) => m.code(),
            ServerError::Engine(_) => ErrorCode::Internal,
        };
        ViewerError::new(code, e.to_string())
    }
}
