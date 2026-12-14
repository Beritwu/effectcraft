//! File access confinement for automation (`effectcraft-cli mcp --automation-read-root DIR
//! --automation-write-root DIR`, as in PhotoCraft): an agent may only read files under a read
//! root (or a write root) and only write under a write root.
//!
//! Every engine command an agent runs ([`effectcraft_engine::Session::execute`], also each step
//! of an `engine.batch` and of a replay) is checked before it runs: its file parameters must be
//! absolute paths inside the roots (symbolic links resolved, no `..`), any other absolute path in
//! its parameters too, and commands that write to a file they are not given (Save, Increment and
//! Save, rendering the Render Queue) are checked against where they would write. Queueing a
//! render without naming its output needs a saved project, because the default output of an
//! unsaved one is the home folder. In a confined session the footage and other files a project or
//! an imported file names are read only inside the roots ([`ConfinedFootage`],
//! [`ConfinedServices`]). Commands that run code or open other applications (scripts, ScriptUI
//! panels and the events that reach them, Execute File, effect helpers, Reveal in Finder…) are
//! refused while confined, as is granting scripts the file and network access the user withheld.
//!
//! The implementation is shared below L5 ([`effectcraft_engine::confine`], D01-02): a confined
//! [`effectcraft_engine::Session`] enforces the policy itself — so native SDK and headless
//! callers can't bypass it — and native entry points check their own paths with
//! [`effectcraft_engine::Session::check_read_path`] / [`effectcraft_engine::Session::check_write_path`].
//! This module re-exports it and maps [`ConfinementError`] onto [`crate::Error`].

pub use effectcraft_engine::confine::{Access, ConfinedFootage, ConfinedServices, Confinement, ConfinementError, Lookup};

impl From<ConfinementError> for crate::Error {
    fn from(e: ConfinementError) -> crate::Error {
        match e {
            ConfinementError::Denied(m) => crate::Error::Denied(m),
            ConfinementError::Other(m) => crate::Error::Other(m),
        }
    }
}
