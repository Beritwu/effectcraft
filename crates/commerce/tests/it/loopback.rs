//! A tiny in-process HTTP/1.1 server on `127.0.0.1:0` for the loopback proofs: it speaks the
//! exact JSON contracts of the issuing service and the relay worker, so the real `ureq`-backed
//! clients are proven end-to-end without ever touching `kinelume.dev` / `staging.kinelume.dev`.
//!
//! The server owns one listener thread; `Drop` signals it, pokes the listener to unblock
//! `accept` and joins the thread, so no child thread outlives the test.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::Value;

/// One inbound request, as the handler sees it.
#[derive(Clone, Debug)]
pub struct Request<'a> {
    /// The method (`GET`, `POST`, `PUT`, `DELETE`).
    pub method: &'a str,
    /// The path without the query.
    pub path: &'a str,
    /// The decoded query parameters.
    pub query: BTreeMap<String, String>,
    /// The request headers, lower-cased names.
    pub headers: BTreeMap<String, String>,
    /// The raw body bytes.
    pub body: Vec<u8>,
    /// The body parsed as JSON, when it was JSON.
    pub json: Option<Value>,
}

/// What a handler answers: a JSON envelope, or raw bytes with a content type (the signed
/// storage transfer flow moves real PNG bytes, not JSON).
#[derive(Clone, Debug)]
pub enum TestResponse {
    /// A JSON body with a status.
    Json(u16, Value),
    /// A raw body with a status and content type.
    Raw {
        /// The HTTP status.
        status: u16,
        /// The `Content-Type`.
        content_type: String,
        /// The body bytes.
        body: Vec<u8>,
    },
}

/// The route handler.
pub type Handler = Arc<dyn Fn(&Request<'_>) -> TestResponse + Send + Sync>;

/// The running loopback server.
pub struct LoopbackServer {
    /// The `http://127.0.0.1:PORT` base URL clients point at.
    pub base_url: String,
    addr: String,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl LoopbackServer {
    /// Bind `127.0.0.1:0` and serve `handler` until this value is dropped.
    pub fn start(handler: Handler) -> LoopbackServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the loopback listener");
        let addr = listener.local_addr().expect("the listener has an address");
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = {
            let shutdown = shutdown.clone();
            std::thread::Builder::new()
                .name("commerce-loopback".into())
                .spawn(move || {
                    for stream in listener.incoming() {
                        if shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        let Ok(mut stream) = stream else { continue };
                        if shutdown.load(Ordering::SeqCst) {
                            break;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                        let _ = serve_connection(&mut stream, &handler);
                    }
                })
                .expect("the loopback thread spawns")
        };
        LoopbackServer { base_url: format!("http://{addr}"), addr: addr.to_string(), shutdown, handle: Some(handle) }
    }
}

impl Drop for LoopbackServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // Poke the listener so `accept` returns and the thread observes the flag.
        let _ = TcpStream::connect(&self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_connection(stream: &mut TcpStream, handler: &Handler) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    let content_length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        use std::io::Read;
        reader.read_exact(&mut body)?;
    }
    // Answer `Expect: 100-continue` promptly so the client never waits out its continue timer.
    if headers.get("expect").is_some_and(|v| v.eq_ignore_ascii_case("100-continue")) {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        stream.flush()?;
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_string(), parse_query(query)),
        None => (target.clone(), BTreeMap::new()),
    };
    let json = if body.is_empty() { None } else { serde_json::from_slice(&body).ok() };
    let request = Request { method: &method, path: &path, query, headers, body, json };
    let (status, content_type, payload) = match handler(&request) {
        TestResponse::Json(status, value) => {
            let payload = serde_json::to_vec(&value).unwrap_or_else(|_| b"{}".to_vec());
            (status, "application/json; charset=utf-8".to_string(), payload)
        }
        TestResponse::Raw { status, content_type, body } => (status, content_type, body),
    };
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "OK",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&payload)?;
    stream.flush()?;
    let _ = stream.shutdown(std::net::Shutdown::Both);
    Ok(())
}

fn parse_query(query: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for pair in query.split('&') {
        if let Some((key, value)) = pair.split_once('=') {
            out.insert(percent_decode(key), percent_decode(value));
        }
    }
    out
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len() + 1
            && let Ok(byte) = u8::from_str_radix(&value[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Shared mutable state a handler closure runs against.
pub struct Shared<T>(pub Arc<Mutex<T>>);

impl<T> Shared<T> {
    /// Wrap fresh state.
    pub fn new(value: T) -> Shared<T> {
        Shared(Arc::new(Mutex::new(value)))
    }

    /// Lock the state (a poisoned lock still yields the data: a test failure elsewhere must not
    /// wedge the server thread).
    pub fn lock(&self) -> std::sync::MutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}
