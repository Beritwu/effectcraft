//! A fully wired [`Session`]: footage decoding through `effectcraft-media` (FilmCraft's codecs),
//! the media importer, the expression engine, JavaScript scripting (`effectcraft-script`) and
//! Render Queue export through `effectcraft-export` (craft-libs' encoders). Frontends (desktop,
//! CLI, MCP, web) start here.
//!
//! A headless frontend that needs only part of it wires exactly what it has with
//! [`headless_session_with`]: a [`HeadlessConfig`] toggles every optional capability, and the
//! [`CapabilityStatus`] it returns says what the session has, what it lacks and why
//! (AGENTS.md Rule 15). [`session`] and [`headless_session`] keep wiring everything, as before.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::sync::Arc;

use effectcraft_engine::project::render_queue::OutputFormat;
use effectcraft_engine::{ExportJob, ExportResult, Exporter, Importer, Session};
use effectcraft_project::Footage;
pub use effectcraft_script as script;

pub mod app_dirs;
/// The D00-01 reproducible baseline fixtures (the dual-halo project, the A01 marker WAV and its
/// verifier, the 720-frame performance copy): the crate's integration tests and the
/// `d01_acceptance` benchmark example build on these exact generators, so both derive
/// byte-identical inputs from one definition.
pub mod fixtures;

struct MediaImporter;

impl Importer for MediaImporter {
    fn probe(&self, path: &str) -> Result<Footage, String> {
        effectcraft_media::probe(path).map_err(|e| e.to_string())
    }
    fn probe_noting(&self, path: &str) -> Result<(Footage, Option<String>), String> {
        effectcraft_media::probe_noting(path).map_err(|e| e.to_string())
    }
}

/// Render Queue export via `effectcraft-export`: to the file system, or to `sink` (the web app
/// turns written files into downloads).
#[derive(Default)]
pub struct FileExporter {
    pub sink: Option<Arc<effectcraft_export::Sink>>,
}

impl Exporter for FileExporter {
    fn formats(&self) -> Vec<OutputFormat> {
        effectcraft_export::available_formats()
    }
    fn supports_skip_existing(&self, settings: &effectcraft_project::render_queue::RenderSettings) -> bool {
        // The exporter's existence check precedes storage-overflow redirection.
        self.sink.is_none() && !cfg!(target_arch = "wasm32") && !settings.storage_overflow
    }
    fn export(&self, job: &ExportJob, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<ExportResult, String> {
        effectcraft_engine::render::passes::block_on(self.export_async(job, progress))
    }

    fn export_async<'a>(
        &'a self,
        job: &'a ExportJob<'a>,
        progress: &'a mut dyn FnMut(u64, u64) -> bool,
    ) -> effectcraft_engine::render_queue::LocalFuture<'a, Result<ExportResult, String>> {
        Box::pin(async move {
            let j = effectcraft_export::Job {
                project: job.project,
                footage: job.footage,
                expr: job.expr,
                accel: job.accel,
                comp: job.item.comp,
                settings: &job.item.settings,
                output: &job.item.output,
                path: job.path,
                sink: self.sink.as_deref(),
                options: effectcraft_export::JobOptions {
                    log: job.item.log,
                    label: job.label.clone(),
                    storage: job.storage,
                    overflow: job.project.render_prefs.overflow_folders.clone(),
                    caches: job.caches.map(|c| effectcraft_export::JobCaches { gpu: &c.gpu, cpu: &c.cpu }),
                    renderer: job.renderer,
                    gpu_frames: job.gpu_frames,
                    free_memory: Some(&free_memory),
                    cache_budget: job.cache_budget,
                },
                nested_switches: job.nested_switches,
            };
            match effectcraft_export::export_async(&j, &mut |p| progress(p.done, p.total)).await {
                Ok(r) => Ok(ExportResult {
                    path: r.path,
                    frames: r.frames,
                    width: r.width,
                    height: r.height,
                    bytes: r.bytes,
                    seconds: r.seconds,
                    audio: r.audio,
                    log: r.log,
                    overflow: r.overflow,
                    timing: Some(r.timing),
                }),
                Err(effectcraft_export::ExportError::Cancelled) => Err(effectcraft_engine::render_queue::CANCELLED.into()),
                Err(e) => Err(e.to_string()),
            }
        })
    }
}

/// The memory the system can hand out now, for an export's Auto CPU frames in flight (#1615).
fn free_memory() -> Option<u64> {
    effectcraft_engine::sysinfo::memory().map(|m| m.available)
}

/// A new session with media, import, expressions, scripting and export enabled.
pub fn session() -> Session {
    assemble(&HeadlessConfig::default())
}

/// Wires a session from `config` — the shared body of [`session`] (every capability on, as
/// before) and [`headless_session_with`]. A capability `config` leaves off stays at its
/// [`Session`] default (`None`, the engine's no-footage source); [`CapabilityStatus`] reports
/// it as missing or disabled with a reason (AGENTS.md Rule 15).
fn assemble(config: &HeadlessConfig) -> Session {
    let plugins = config.wasm_plugins && effectcraft_plugin::wasm_available();
    let mut s = Session {
        // The desktop app, the CLI and the MCP server share installed Roto Brush models.
        models_dir: config_dir().map(|d| d.join("models")),
        exporter: config.export.then(|| Arc::new(FileExporter::default()) as Arc<dyn Exporter>),
        importer: config.media_import.then(|| Arc::new(MediaImporter) as Arc<dyn Importer>),
        expr: config.expressions.then(|| Arc::new(effectcraft_expr::Expressions) as Arc<dyn effectcraft_engine::render::ExprHost>),
        expr_check: config.expressions.then_some(effectcraft_expr::check_syntax),
        plugin_loader: plugins.then_some(effectcraft_plugin::loader as effectcraft_engine::PluginLoader),
        helpers: if config.external_helpers { helper_hooks() } else { None },
        plugin_previewer: plugins.then_some(effectcraft_plugin::preview as effectcraft_engine::PluginPreviewer),
        plugins_dir: config_dir().map(|d| d.join("Plug-ins")),
        ..Default::default()
    };
    if config.media_import {
        s.footage = Arc::new(effectcraft_media::MediaPool::new());
    }
    if config.scripting {
        effectcraft_script::install(&mut s);
    }
    // The caches' common budget from the start (#3298): the CLI and the MCP server never load
    // the settings, and the caches have no limits of their own below it. Without a memory
    // reading yet, the budget for unknown RAM ([`headless_session`] takes one).
    s.apply_cache_budgets();
    // A session without a memory reading: a request for a file's planes over the fixed limit
    // asks for it once (#3749).
    effectcraft_engine::render::memory::set_decode_limit_source(Some(installed_memory_budget));
    s
}

/// [`session`] for a frontend without a window (the CLI, its MCP server, scripts and replays):
/// reads the system's memory once (#3941), so the caches share the budget of the installed RAM
/// as in the desktop app instead of the budget for unknown RAM. The desktop app reads it in the
/// background every few seconds instead (`Session::memory_tick`); this waits for the reading
/// (about a second on Windows). A session that can't read it keeps the budget for unknown RAM.
/// Its footage frames keep at most [`effectcraft_engine::prefs::HEADLESS_MEDIA_CACHE`] (#4157): a
/// render reads each frame about once, and frames kept up to the whole budget ran a render under
/// a container's memory limit out of memory.
pub fn headless_session() -> Session {
    headless_session_with(HeadlessConfig::default()).0
}

/// Which optional capabilities [`headless_session_with`] wires into the session. Every toggle
/// left off leaves the corresponding [`Session`] fields at their defaults (`None`, the engine's
/// no-footage source), and the [`CapabilityStatus`] reports the capability as disabled — with
/// the reason; a component this build or target cannot provide is reported missing, also with a
/// reason (AGENTS.md Rule 15: a session never presents a capability it does not have).
///
/// [`session`] and [`headless_session`] keep wiring every capability, as before.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeadlessConfig {
    /// Footage decoding (`effectcraft-media`'s pool) and the media importer (File ▸ Import).
    pub media_import: bool,
    /// The expression engine (`effectcraft-expr`): property expressions and `expr.*`.
    pub expressions: bool,
    /// JavaScript scripting (`effectcraft-script`): `script.run` and `.jsx`/`.js` files.
    pub scripting: bool,
    /// WebAssembly effect plug-ins (wasmi): `effect.plugins.load` and `library.preview`.
    pub wasm_plugins: bool,
    /// External effect helpers as child processes (`effectcraft-helper-host`; native builds).
    pub external_helpers: bool,
    /// Render Queue export (`effectcraft-export`).
    pub export: bool,
}

impl Default for HeadlessConfig {
    /// Every capability wired — what [`session`] and [`headless_session`] build.
    fn default() -> Self {
        HeadlessConfig { media_import: true, expressions: true, scripting: true, wasm_plugins: true, external_helpers: true, export: true }
    }
}

impl HeadlessConfig {
    /// Nothing optional wired: the engine alone. The [`CapabilityStatus`] reports every
    /// capability disabled; the session still runs compositions, layers and renders without them.
    pub fn minimal() -> Self {
        HeadlessConfig { media_import: false, expressions: false, scripting: false, wasm_plugins: false, external_helpers: false, export: false }
    }
}

/// One optional capability of a session: wired, turned off by [`HeadlessConfig`], or not
/// available in this build or on this target — each not-enabled state says why
/// (AGENTS.md Rule 15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CapabilityState {
    /// Wired into the session.
    Enabled,
    /// Turned off by [`HeadlessConfig`].
    Disabled { reason: String },
    /// Asked for, but this build or target cannot provide it.
    Missing { reason: String },
}

/// The state of every optional capability of a session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapabilityStatus {
    pub media_import: CapabilityState,
    pub expressions: CapabilityState,
    pub scripting: CapabilityState,
    pub wasm_plugins: CapabilityState,
    pub external_helpers: CapabilityState,
    pub export: CapabilityState,
}

impl CapabilityStatus {
    /// Every capability's state, as (name, state) pairs.
    pub fn all(&self) -> [(&'static str, &CapabilityState); 6] {
        [
            ("media_import", &self.media_import),
            ("expressions", &self.expressions),
            ("scripting", &self.scripting),
            ("wasm_plugins", &self.wasm_plugins),
            ("external_helpers", &self.external_helpers),
            ("export", &self.export),
        ]
    }

    /// True when every capability is [`CapabilityState::Enabled`].
    pub fn is_full(&self) -> bool {
        self.all().iter().all(|(_, state)| matches!(state, CapabilityState::Enabled))
    }

    /// Every capability that is not enabled, as (name, reason): what a frontend tells someone
    /// who asked for more than the session has (AGENTS.md Rule 15).
    pub fn unavailable(&self) -> Vec<(&'static str, String)> {
        let mut out = vec![];
        for (name, state) in self.all() {
            match state {
                CapabilityState::Enabled => {}
                CapabilityState::Disabled { reason } | CapabilityState::Missing { reason } => out.push((name, reason.clone())),
            }
        }
        out
    }
}

/// [`headless_session`] with the optional capabilities `config` selects, plus the state of
/// every one of them ([`CapabilityStatus`]): what is wired, what `config` turned off and what
/// this build or target cannot provide, each with a reason (AGENTS.md Rule 15).
pub fn headless_session_with(config: HeadlessConfig) -> (Session, CapabilityStatus) {
    let mut s = assemble(&config);
    // The headless parts of `headless_session` (#3941, #4157).
    s.footage_cap = Some(usize::try_from(effectcraft_engine::prefs::HEADLESS_MEDIA_CACHE).unwrap_or(usize::MAX));
    s.apply_cache_budgets();
    s.take_memory_reading(effectcraft_engine::sysinfo::memory());
    let status = CapabilityStatus {
        media_import: toggled(config.media_import, "media and import (effectcraft-media)"),
        expressions: toggled(config.expressions, "expressions (effectcraft-expr)"),
        scripting: toggled(config.scripting, "scripting (effectcraft-script)"),
        wasm_plugins: if !config.wasm_plugins {
            CapabilityState::Disabled { reason: "wasm_plugins is off in HeadlessConfig".into() }
        } else if !effectcraft_plugin::wasm_available() {
            CapabilityState::Missing { reason: "the WebAssembly plug-in runtime is not compiled into this build (effectcraft-plugin's `wasm` feature)".into() }
        } else {
            CapabilityState::Enabled
        },
        external_helpers: if !config.external_helpers {
            CapabilityState::Disabled { reason: "external_helpers is off in HeadlessConfig".into() }
        } else if s.helpers.is_none() {
            CapabilityState::Missing { reason: "external helpers run as child processes, which this target does not have".into() }
        } else {
            CapabilityState::Enabled
        },
        export: toggled(config.export, "export (effectcraft-export)"),
    };
    (s, status)
}

/// A capability that only its [`HeadlessConfig`] toggle decides: the state, or why it is off.
fn toggled(on: bool, name: &str) -> CapabilityState {
    if on { CapabilityState::Enabled } else { CapabilityState::Disabled { reason: format!("{name} is off in HeadlessConfig") } }
}

/// The state of the optional capabilities a session actually has wired, read from the session's
/// own fields — for a session built elsewhere (a frontend's own wiring, [`session`],
/// [`headless_session`]). One this session lacks is [`CapabilityState::Missing`]: from the fields
/// alone a [`HeadlessConfig`] toggle-off cannot be told from a build without the component, so
/// the reason says the session lacks it; the status [`headless_session_with`] returns tells them
/// apart.
pub fn capability_status(session: &Session) -> CapabilityStatus {
    let wired = |on: bool, name: &str| {
        if on { CapabilityState::Enabled } else { CapabilityState::Missing { reason: format!("{name} is not wired into this session") } }
    };
    CapabilityStatus {
        media_import: wired(session.importer.is_some(), "media and import"),
        expressions: wired(session.expr.is_some() && session.expr_check.is_some(), "expressions"),
        scripting: wired(session.script.is_some(), "scripting"),
        wasm_plugins: wired(session.plugin_loader.is_some(), "WebAssembly plug-ins"),
        external_helpers: wired(session.helpers.is_some(), "external helpers"),
        export: wired(session.exporter.is_some(), "export"),
    }
}

/// The memory budget of the installed RAM with the default settings: what one file's decoded
/// planes may take when a request is over the fixed limit and the session read no memory.
fn installed_memory_budget() -> Option<usize> {
    let memory = effectcraft_engine::sysinfo::memory()?;
    Some(effectcraft_engine::prefs::Prefs::default().memory_budget(Some(memory), false).bytes)
}

/// External effect helpers run as child processes: native builds only.
#[cfg(not(target_arch = "wasm32"))]
fn helper_hooks() -> Option<effectcraft_engine::HelperHooks> {
    use effectcraft_helper_host as hh;
    // Effects that keep stopping their helper are remembered in the settings folder.
    if let Some(dir) = config_dir() {
        hh::blocklist::set_state_dir(dir);
    }
    fn scan(retry: bool) -> serde_json::Value {
        hh::scan_paths(&hh::default_search_paths(config_dir().as_deref()), retry)
    }
    Some(effectcraft_engine::HelperHooks { scan, load: hh::load_path, list: hh::list })
}

#[cfg(target_arch = "wasm32")]
fn helper_hooks() -> Option<effectcraft_engine::HelperHooks> {
    None
}

/// Stop the external effect helpers (when the app quits).
pub fn stop_helpers() {
    #[cfg(not(target_arch = "wasm32"))]
    effectcraft_helper_host::stop_all();
}

/// The platform config directory for EffectCraft (`EFFECTCRAFT_CONFIG_DIR` overrides):
/// `~/Library/Application Support/EffectCraft` (macOS), `%APPDATA%\EffectCraft` (Windows),
/// `$XDG_CONFIG_HOME/effectcraft` or `~/.config/effectcraft` (Linux and others). A `portable.txt`
/// beside the executable puts it in `EffectCraftData` there instead ([`app_dirs`]). A Nightly launch
/// uses the private profile root its launcher selected (`app_dirs::set_profile_root`).
pub fn config_dir() -> Option<std::path::PathBuf> {
    app_dirs::current().dir.clone()
}

#[cfg(test)]
mod tests;
