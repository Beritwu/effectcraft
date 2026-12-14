//! Session-side confinement enforcement (D01-02, S05): the file access policy every host sets
//! once ([`Session::confine`]), applied by [`Session::execute`] to every command — the steps of
//! an `engine.batch` and of a replay included — so a native SDK or headless caller can't reach
//! outside the session's roots even without `effectcraft-automation`. The policy is
//! session-wide: [`Session::replace_project`] and [`Session::without_gate`] never clear it.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;

use crate::confine::{Access, ConfinedFootage, ConfinedServices, Confinement, Lookup};
use crate::{Result, Session};

impl Session {
    /// Confine this session's file access to `confinement`'s roots: [`Session::execute`] checks
    /// every command against them first (see [`Session::enforce_confinement`]), and the session's
    /// own [`Session::footage`] and [`Session::services`] are wrapped ([`ConfinedFootage`],
    /// [`ConfinedServices`]) so the files a project or an imported file names by itself are read
    /// only inside the read roots too. Call it once, before the session opens or imports
    /// anything; it is the session's security policy and stays for its whole life.
    pub fn confine(&mut self, confinement: Confinement) {
        self.footage = Arc::new(ConfinedFootage::new(self.footage.clone(), confinement.clone()));
        self.services = Arc::new(ConfinedServices::new(self.services.clone(), confinement.clone()));
        self.confinement = Some(confinement);
    }

    /// Check `id` and `params` against [`Session::confinement`] before the command runs
    /// ([`Session::execute`]): the same [`Confinement::check_command`] + [`Lookup`] checks
    /// `effectcraft-automation`'s `Backend::exec` makes, with the lookups run in this session.
    /// A refusal returns before anything runs, so it changes no project state and adds no
    /// [`Session::journal`] entry. `Ok` when the session isn't confined.
    pub(crate) fn enforce_confinement(&mut self, id: &str, params: &Value) -> Result<()> {
        let Some(confinement) = self.confinement.clone() else { return Ok(()) };
        for lookup in confinement.check_command(id, params)? {
            let query = match lookup {
                Lookup::ProjectFile | Lookup::ProjectRead | Lookup::QueueDefault => "project.summary",
                Lookup::RenderOutputs => "renderQueue.list",
            };
            let found = self.execute(query, Value::Object(Default::default()))?;
            confinement.check_lookup(&lookup, &found)?;
        }
        Ok(())
    }

    /// Refuse `path` for reading by a native entry point (an import, an open, a read the caller
    /// does itself): outside the read roots when the session is confined ([`Session::confine`]),
    /// and `Ok` with the resolved real path when it is inside. An unconfined session reads
    /// anywhere, as before.
    pub fn check_read_path(&self, path: &str) -> Result<PathBuf> {
        match &self.confinement {
            Some(confinement) => confinement.check(path, Access::Read).map_err(Into::into),
            None => Ok(PathBuf::from(path)),
        }
    }

    /// Refuse `path` for writing by a native entry point (an export, a save the caller does
    /// itself): outside the write roots when the session is confined, or one of the files the
    /// project reads — a footage file, a proxy, the project file itself ([`Session::refuse_export`],
    /// which also applies the scripting write setting). Both refusals hold in an unconfined
    /// session for the files the project reads. `Ok` with the path when it may be written; under
    /// confinement the resolved real path (symbolic links followed), and the source guard is
    /// checked against it too, so a link inside a write root that leads to a file the project
    /// reads is refused through the file it lands on, not only through the spelled path.
    pub fn check_write_path(&self, path: &str) -> Result<PathBuf> {
        match &self.confinement {
            Some(confinement) => {
                let resolved = confinement.check(path, Access::Write)?;
                self.refuse_export(path)?;
                if resolved.as_os_str() != std::ffi::OsStr::new(path) {
                    self.refuse_export(&resolved.to_string_lossy())?;
                }
                Ok(resolved)
            }
            None => {
                self.refuse_export(path)?;
                Ok(PathBuf::from(path))
            }
        }
    }
}
