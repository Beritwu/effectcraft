//! The confined FilmCraft worker subprocess (D00-04). Thin shim: every line of behaviour lives
//! in the library (`crate::worker_main` + `crate::fcstate`) so it is testable in-process, and
//! the binary only wires stdio. Native only — on wasm32 the main is empty and links nothing,
//! which keeps `cargo check --target wasm32-unknown-unknown -p effectcraft-filmcraft` clean.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    std::process::exit(i32::from(effectcraft_filmcraft::worker_main::run()));
}

#[cfg(target_arch = "wasm32")]
fn main() {}
