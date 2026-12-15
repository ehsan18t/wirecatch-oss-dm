//! A local HTTP server for a set of files, each at its own path: what a test
//! of a manifest, a playlist or a page with several parts downloads from.
//!
//! Each file is served with byte ranges and an optional `Content-Type`. A
//! file can be made to fail a set number of times, to answer slowly, never to
//! answer, or to be sent at a limited speed, and every request answered is
//! logged with its headers, so a test can check what was asked for, how often
//! and how many requests ran at once.
//!
//! ```no_run
//! # async fn example() {
//! use std::time::Duration;
//! use wirecatch_test_support::files::FileServer;
//!
//! let server = FileServer::start().await;
//! server.put_typed("live/index.m3u8", "#EXTM3U\n", "application/vnd.apple.mpegurl");
//! server.put("live/seg0.ts", vec![0x47; 188]);
//! server.fail("live/seg0.ts", 2, 503);
//! server.delay("live/seg0.ts", Duration::from_millis(50));
//! let playlist = server.url("live/index.m3u8");
//! // ... download `playlist`, then:
//! assert_eq!(server.requests("live/seg0.ts"), 3);
//! # }
//! ```

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use url::Url;

use crate::http::{ByteGate, Seen, index, parse_range, path_key, throttled};

/// One file and how it is served.
#[derive(Clone, Default)]
struct File {
    body: Bytes,
    content_type: Option<String>,
    etag: Option<String>,
    ignore_ranges: bool,
    set_cookie: Option<String>,
    /// The next this many requests get `fail_status` instead of the file.
    failures: usize,
    fail_status: u16,
    /// How long every request waits before it is answered.
    delay: Duration,
    /// Bytes per second the body is sent at, if limited.
    bps: Option<u64>,
    /// What the body may send, when a test holds it.
    gate: Option<Arc<ByteGate>>,
    /// Requests are taken and never answered.
    hangs: bool,
}

#[derive(Default)]
struct Inner {
    /// The files by path, each starting with `/`.
    files: Mutex<HashMap<String, File>>,
    log: Mutex<Vec<Seen>>,
    /// Requests being answered now.
    active: AtomicUsize,
    /// The most requests answered at the same time.
    max_active: AtomicUsize,
}

/// A running server for a set of files; it stops with the test's runtime.
/// A path with no file is answered with `404`.
pub struct FileServer {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    inner: Arc<Inner>,
}

impl FileServer {
    /// Starts a server with no files on a free port of 127.0.0.1.
    pub async fn start() -> Self {
        let inner = Arc::new(Inner::default());
        let app = Router::new()
            .route("/{*path}", get(serve))
            .with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            base: format!("http://{addr}"),
            inner,
        }
    }

    /// The URL of `path` on this server; a leading `/` is optional.
    #[must_use]
    pub fn url(&self, path: &str) -> Url {
        Url::parse(&format!("{}{}", self.base, path_key(path))).unwrap()
    }

    /// Serves `body` at `path` with no `Content-Type`, replacing any file
    /// there (and how it was set to fail or wait).
    pub fn put(&self, path: &str, body: impl Into<Bytes>) {
        self.insert(path, body.into(), None);
    }

    /// Serves `body` at `path` with `content_type`, replacing any file there.
    pub fn put_typed(&self, path: &str, body: impl Into<Bytes>, content_type: &str) {
        self.insert(path, body.into(), Some(content_type.to_string()));
    }

    /// How this version of a file identifies itself and whether it answers range requests.
    pub fn set_version(&self, path: &str, etag: Option<&str>, ranges: bool) {
        self.change(path, |file| {
            file.etag = etag.map(str::to_owned);
            file.ignore_ranges = !ranges;
        });
    }

    /// Adds a Set-Cookie header to the response for this file.
    pub fn set_cookie(&self, path: &str, value: &str) {
        self.change(path, |file| file.set_cookie = Some(value.to_owned()));
    }

    /// The next `times` requests for the file at `path` are answered with
    /// `status` instead.
    ///
    /// # Panics
    ///
    /// If no file was put at `path`, or `status` is not a valid status code.
    pub fn fail(&self, path: &str, times: usize, status: u16) {
        assert!(
            StatusCode::from_u16(status).is_ok(),
            "{status} is not a status code"
        );
        self.change(path, |file| {
            file.failures = times;
            file.fail_status = status;
        });
    }

    /// Every request for the file at `path` waits `delay` before it is
    /// answered, failures included.
    ///
    /// # Panics
    ///
    /// If no file was put at `path`.
    pub fn delay(&self, path: &str, delay: Duration) {
        self.change(path, |file| file.delay = delay);
    }

    /// With `hangs`, every request for the file at `path` from now on is
    /// taken and never answered, as by a server that hangs, so a test can act
    /// while a client waits for it for as long as it likes. It is logged once
    /// it arrives. Without, the next requests are answered again.
    ///
    /// # Panics
    ///
    /// If no file was put at `path`.
    pub fn hang(&self, path: &str, hangs: bool) {
        self.change(path, |file| file.hangs = hangs);
    }

    /// The file at `path` sends `bytes` in all from the next request on, then holds until [`release`](Self::release).
    pub fn hold_after(&self, path: &str, bytes: u64) {
        self.change(path, |file| {
            let gate = ByteGate::default();
            gate.hold_after(bytes);
            file.gate = Some(Arc::new(gate));
        });
    }

    /// Lets what `hold_after` held of the file at `path`, and all later answers, go out.
    pub fn release(&self, path: &str) {
        self.change(path, |file| {
            if let Some(gate) = file.gate.take() {
                gate.open();
            }
        });
    }

    /// The file at `path` is sent at `bps` bytes per second from the next
    /// request on, or at full speed again with `None`.
    ///
    /// # Panics
    ///
    /// If no file was put at `path`.
    pub fn throttle(&self, path: &str, bps: Option<u64>) {
        self.change(path, |file| file.bps = bps);
    }

    /// Every request so far, in the order they arrived.
    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        self.inner.log.lock().unwrap().clone()
    }

    /// Every request for `path` so far, in the order they arrived.
    #[must_use]
    pub fn seen_at(&self, path: &str) -> Vec<Seen> {
        let path = path_key(path);
        self.inner
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.path == path)
            .cloned()
            .collect()
    }

    /// How many requests asked for `path`.
    #[must_use]
    pub fn requests(&self, path: &str) -> usize {
        self.seen_at(path).len()
    }

    /// The most requests that were being answered at the same time.
    #[must_use]
    pub fn max_active(&self) -> usize {
        self.inner.max_active.load(Ordering::SeqCst)
    }

    fn insert(&self, path: &str, body: Bytes, content_type: Option<String>) {
        let file = File {
            body,
            content_type,
            ..File::default()
        };
        self.inner
            .files
            .lock()
            .unwrap()
            .insert(path_key(path), file);
    }

    fn change(&self, path: &str, change: impl FnOnce(&mut File)) {
        let mut files = self.inner.files.lock().unwrap();
        let Some(file) = files.get_mut(&path_key(path)) else {
            panic!("put a file at {path} before changing how it is served");
        };
        change(file);
    }
}

/// Counts a request as being answered until it is dropped.
struct Active(Arc<Inner>);

impl Active {
    fn begin(inner: &Arc<Inner>) -> Self {
        let now = inner.active.fetch_add(1, Ordering::SeqCst) + 1;
        inner.max_active.fetch_max(now, Ordering::SeqCst);
        Self(inner.clone())
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn serve(
    State(inner): State<Arc<Inner>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let _active = Active::begin(&inner);
    let path = uri.path().to_string();
    // Take the file and use up one failure under the same lock, so parallel
    // requests never share one.
    let file = {
        let mut files = inner.files.lock().unwrap();
        files.get_mut(&path).map(|file| {
            let failing = file.failures > 0;
            if failing {
                file.failures -= 1;
            }
            (file.clone(), failing)
        })
    };
    let (status, response) = match &file {
        None => (
            StatusCode::NOT_FOUND,
            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::empty()),
        ),
        Some((file, true)) => {
            let status = StatusCode::from_u16(file.fail_status).unwrap();
            (
                status,
                with_cookie(Response::builder().status(status), file).body(Body::empty()),
            )
        }
        Some((file, false)) => answer(file, &headers),
    };
    inner.log.lock().unwrap().push(Seen {
        at: Instant::now(),
        wall: SystemTime::now(),
        path,
        headers,
        status: status.as_u16(),
        peer,
        sent: Arc::default(),
    });
    if let Some((file, _)) = file {
        if file.hangs {
            std::future::pending::<()>().await;
        }
        if !file.delay.is_zero() {
            tokio::time::sleep(file.delay).await;
        }
    }
    response.unwrap()
}

/// `body` in pieces, each as `gate` lets it go.
fn gated(
    body: Bytes,
    gate: Arc<ByteGate>,
) -> impl futures_util::Stream<Item = Result<Bytes, std::convert::Infallible>> {
    futures_util::stream::unfold((body, gate), |(mut body, gate)| async move {
        if body.is_empty() {
            return None;
        }
        let granted = gate.take(body.len() as u64).await;
        let piece = body.split_to(index(granted));
        Some((Ok(piece), (body, gate)))
    })
}

fn with_cookie(
    builder: axum::http::response::Builder,
    file: &File,
) -> axum::http::response::Builder {
    match &file.set_cookie {
        Some(cookie) => builder.header(header::SET_COOKIE, cookie),
        None => builder,
    }
}

/// The file, or the part of it the `Range` header asks for.
fn answer(file: &File, headers: &HeaderMap) -> (StatusCode, axum::http::Result<Response>) {
    let len = file.body.len() as u64;
    let mut builder = with_cookie(Response::builder(), file);
    let range = if file.ignore_ranges {
        None
    } else {
        builder = builder.header(header::ACCEPT_RANGES, "bytes");
        parse_range(headers, len)
    };
    if let Some(etag) = &file.etag {
        builder = builder.header(header::ETAG, etag);
    }
    if let Some(content_type) = &file.content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    let (status, body) = match range {
        Some((start, _)) if start >= len => {
            let response = builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                .body(Body::empty());
            return (StatusCode::RANGE_NOT_SATISFIABLE, response);
        }
        Some((start, end)) => {
            builder = builder.header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{}/{len}", end - 1),
            );
            let part = file.body.slice(index(start)..index(end));
            (StatusCode::PARTIAL_CONTENT, part)
        }
        None => (StatusCode::OK, file.body.clone()),
    };
    let builder = builder
        .status(status)
        .header(header::CONTENT_LENGTH, body.len());
    let response = match (&file.gate, file.bps) {
        (Some(gate), _) => builder.body(Body::from_stream(gated(body, gate.clone()))),
        (None, Some(bps)) => builder.body(Body::from_stream(throttled(body, bps))),
        (None, None) => builder.body(Body::from(body)),
    };
    (status, response)
}

#[cfg(test)]
mod tests {
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpStream;

    use super::{FileServer, Ordering};
    use crate::PATIENCE;

    #[tokio::test]
    async fn a_request_is_recorded_when_it_arrives() {
        let server = FileServer::start().await;
        server.put("file", b"body".as_slice());
        server.hang("file", true);
        let url = server.url("file");
        let address = (url.host_str().unwrap(), url.port().unwrap());
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /file HTTP/1.1\r\nHost: test\r\n\r\n")
            .await
            .unwrap();
        let deadline = std::time::Instant::now() + PATIENCE;
        while server.requests("file") == 0 {
            assert!(
                std::time::Instant::now() < deadline,
                "a request still unanswered was not recorded"
            );
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(server.requests("file"), 1);
        assert_eq!(
            server.inner.active.load(Ordering::SeqCst),
            1,
            "the logged request is still waiting for its answer"
        );
    }
}
