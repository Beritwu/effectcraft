//! The worker binary's main loop (`src/bin/worker.rs` delegates here).
//!
//! The loop is strictly sequential: one request in, one response out — which is what makes the
//! snapshot reads consistent (a snapshot cannot interleave with a mutation) and the protocol
//! easy to audit. Background tasks run on their own threads and are polled by handle, so they
//! outlive any client. On stdin EOF (or a `shutdown` request) the loop ends and the process
//! exits — the coordinator's `Drop` closes stdin and then blocks on `wait`, so no zombie is
//! ever left.
//!
//! Startup discipline: the authorized roots arrive as CLI arguments; a missing, unreadable or
//! non-directory root (or no roots at all) refuses the whole start — the worker prints a typed
//! refusal on stderr and exits non-zero, and the coordinator maps that to "FC unavailable with
//! an explicit reason".

use std::io::{self, Write};
use std::path::PathBuf;

use crate::d04::D04Refusal;
use crate::fcstate::FcState;
use crate::wire::{WireRequest, WireResponse, read_frame, write_frame};

/// Exit code the worker uses when it refuses to start (roots missing/unavailable).
pub const REFUSAL_EXIT_CODE: u8 = 3;
/// Exit code when the serve loop itself broke.
pub const LOOP_ERROR_EXIT_CODE: u8 = 4;

/// Parse `--read-root <path>` / `--write-root <path>` (each repeatable).
pub fn parse_roots(args: &[String]) -> Result<(Vec<PathBuf>, Vec<PathBuf>), D04Refusal> {
    let mut read = Vec::new();
    let mut write = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--read-root" => {
                let Some(p) = args.get(i + 1) else {
                    return Err(D04Refusal::new("BAD_ARGS", "--read-root", "the flag needs a path"));
                };
                read.push(PathBuf::from(p));
                i += 2;
            }
            "--write-root" => {
                let Some(p) = args.get(i + 1) else {
                    return Err(D04Refusal::new("BAD_ARGS", "--write-root", "the flag needs a path"));
                };
                write.push(PathBuf::from(p));
                i += 2;
            }
            other => return Err(D04Refusal::new("BAD_ARGS", other, "the worker takes only --read-root/--write-root")),
        }
    }
    Ok((read, write))
}

/// Serve one stdin/stdout pair until EOF or shutdown.
pub fn serve(reader: &mut impl std::io::Read, writer: &mut impl Write, mut state: FcState) -> io::Result<()> {
    let mut shutdown = false;
    while !shutdown {
        let Some(frame) = read_frame(reader)? else { break };
        let req: WireRequest = match serde_json::from_slice(&frame) {
            Ok(r) => r,
            Err(e) => {
                let resp = WireResponse::Error { request_id: String::new(), message: format!("the request does not parse: {e}") };
                write_json(writer, &resp)?;
                continue;
            }
        };
        let is_shutdown = matches!(req, WireRequest::Shutdown);
        let resp = state.dispatch(&req);
        write_json(writer, &resp)?;
        shutdown = is_shutdown;
    }
    Ok(())
}

fn write_json(writer: &mut impl Write, resp: &WireResponse) -> io::Result<()> {
    // A WireResponse is a fixed-shape enum; serialisation cannot fail on its own data.
    let bytes = serde_json::to_vec(resp).unwrap_or_else(|_| br#"{"kind":"error","request_id":"","message":"serialisation bug"}"#.to_vec());
    write_frame(writer, &bytes)
}

/// The binary entry point: parse roots, build the state (refusing the start when the roots are
/// not usable), then serve stdio. Returns the process exit code.
pub fn run() -> u8 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (read, write) = match parse_roots(&args) {
        Ok(v) => v,
        Err(e) => return refusal_exit(&e),
    };
    let state = match FcState::new(&read, &write) {
        Ok(s) => s,
        Err(e) => return refusal_exit(&e),
    };
    let stdin = io::stdin();
    let mut input = stdin.lock();
    let stdout = io::stdout();
    let mut output = stdout.lock();
    match serve(&mut input, &mut output, state) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(output, "worker loop error: {e}");
            LOOP_ERROR_EXIT_CODE
        }
    }
}

fn refusal_exit(e: &D04Refusal) -> u8 {
    let mut err = io::stderr();
    let line = serde_json::to_string(e).unwrap_or_else(|_| format!("{{\"code\":\"{}\"}}", e.code));
    let _ = writeln!(err, "{line}");
    REFUSAL_EXIT_CODE
}
