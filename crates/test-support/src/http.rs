//! A small HTTP server for tests: serves a byte buffer with optional range
//! support, per-connection throttling, injected disconnects, custom headers,
//! redirects, busy answers with `Retry-After`, a connection limit and a limit on
//! how much one request may ask for, paths answered with an error status and a
//! delay before every answer. Every request is logged with its headers and the
//! connection it came on, so tests can check what was sent.

use std::net::SocketAddr;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode, Uri, header, response};
use axum::response::Response;
use axum::routing::get;
use bytes::Bytes;
use tokio::sync::watch;
use url::Url;

use crate::PATIENCE;

/// How much of the body goes out at once when the speed is not limited.
const UNTHROTTLED_CHUNK: usize = 64 * 1024;
/// The smallest piece of body a throttled connection sends at once.
const MIN_THROTTLED_CHUNK: u64 = 1024;
/// A throttled connection sends its speed in this many pieces a second.
const THROTTLE_STEPS_PER_SECOND: u64 = 20;
const NANOS_PER_SECOND: u128 = 1_000_000_000;

/// How the server behaves. The default serves the whole file with a `200` to
/// every request and ignores `Range`.
#[derive(Clone, Default)]
pub struct Config {
    /// Answers range requests with `206` and advertises `Accept-Ranges`.
    pub ranges: bool,
    /// Bytes per second for each connection.
    pub per_connection_bps: Option<u64>,
    /// The first `n` responses break off after `after` bytes.
    pub drop_first: Option<(usize, u64)>,
    /// The first response (a range request) sends at most this many bytes, with
    /// a matching `Content-Range`, as servers may. It ends cleanly, so the client
    /// must ask again for the rest, with no reset that could race the headers.
    pub short_first: Option<u64>,
    /// The `Content-Disposition` header to send.
    pub content_disposition: Option<String>,
    /// The `ETag` header to send.
    pub etag: Option<String>,
    /// Send no Content-Length (chunked body of unknown size).
    pub omit_length: bool,
    /// Requests for this path get a `302` to this location.
    pub redirect: Option<(String, String)>,
    /// Requests with these sequence numbers (0 is the first) are turned away.
    pub busy: Option<Busy>,
    /// At most this many bodies are served at once; requests beyond it are refused.
    pub max_connections: Option<(usize, Refuse)>,
    /// `Retry-After` sent with a `Refuse::Status` refusal.
    pub refuse_retry_after: Option<String>,
    /// Requests with these sequence numbers are accepted but never answered.
    pub hang: Option<Range<usize>>,
    /// The `Content-Type` header to send.
    pub content_type: Option<String>,
    /// Requests that ask for more than this many bytes, ask for a range with
    /// no end, or ask for no range at all are refused with `403`, the way some
    /// video servers turn away (or slow down) large requests.
    pub max_range: Option<u64>,
    /// Range answers give no size (`Content-Range: bytes 0-99/*`).
    pub unknown_total: bool,
    /// Requests for these paths (each with its leading `/`) are answered with
    /// the status and no body instead of the file, the way a server answers a
    /// link that expired or that needs a sign-in.
    pub refuse_paths: Vec<(String, u16)>,
    /// How long a request for the file waits before it is answered, like a
    /// server that is slow to start.
    pub answer_delay: Option<Duration>,
    /// An answer to a request from this byte sends its headers and then holds
    /// its body until the client breaks it off. With `Some(0)`, the probe a
    /// resuming client reads only the headers of sends no byte of the file,
    /// however long the client takes, and a client that reads it on waits
    /// forever.
    pub hold_bodies_from: Option<u64>,
}

/// Answers a range of requests with a busy status instead of the file.
#[derive(Clone)]
pub struct Busy {
    /// Sequence numbers of the requests to turn away (0 is the first).
    pub requests: Range<usize>,
    /// The status to answer with, such as `503`.
    pub status: u16,
    /// The `Retry-After` header to send with it.
    pub retry_after: Option<String>,
}

/// How a request over the connection limit is turned away.
#[derive(Clone, Copy, Debug)]
pub enum Refuse {
    /// Answer with this status (and no body).
    Status(u16),
    /// Send the `206` headers, then reset the connection before any body byte.
    Reset,
}

/// One request as the server saw it.
#[derive(Clone, Debug)]
pub struct Seen {
    /// When it arrived, for measuring the time between requests.
    pub at: Instant,
    /// When it arrived, by the wall clock, for comparing with dates in headers.
    pub wall: SystemTime,
    /// The path asked for.
    pub path: String,
    /// The request headers.
    pub headers: HeaderMap,
    /// The status the server answered with.
    pub status: u16,
    /// The client's end of the TCP connection the request came on: requests
    /// with the same one shared a connection.
    pub peer: SocketAddr,
    /// Body bytes sent in answer so far, shared with the answer being sent.
    pub(crate) sent: Arc<AtomicU64>,
}

impl Seen {
    /// How many body bytes a [`TestServer`] has sent in answer so far; a
    /// client that breaks an answer off still counts what went out before it
    /// did. A [`FileServer`](crate::files::FileServer) does not count them.
    #[must_use]
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::SeqCst)
    }

    /// The value of header `name`, if it was sent and is text.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(name)
            .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
    }

    /// Whether the path asked for ends in `.` and `extension`, such as `ts`
    /// for a stream segment; compared exactly, as servers compare paths.
    #[must_use]
    pub fn has_extension(&self, extension: &str) -> bool {
        std::path::Path::new(&self.path)
            .extension()
            .is_some_and(|ending| ending == extension)
    }

    /// The range asked for in the `Range` header, `[start, end)`; `end` is
    /// `None` for an open range such as `bytes=100-`.
    #[must_use]
    pub fn range(&self) -> Option<(u64, Option<u64>)> {
        let (start, last) = read_range(self.header("range")?)?;
        let end = match last {
            None => None,
            Some(last) => Some(last.checked_add(1)?),
        };
        Some((start, end))
    }
}

/// What the server has done so far.
#[derive(Default)]
pub struct Stats {
    /// Requests received.
    pub requests: AtomicUsize,
    /// Most bodies served at the same time.
    pub max_concurrent: AtomicUsize,
    /// Bodies actually cut short by `drop_first`.
    pub disconnects: AtomicUsize,
    /// Requests turned away by `max_connections`.
    pub refused: AtomicUsize,
    /// Every request, in the order they arrived.
    pub log: Mutex<Vec<Seen>>,
    current: AtomicUsize,
}

impl Stats {
    /// A copy of the request log.
    #[must_use]
    pub fn seen(&self) -> Vec<Seen> {
        self.log.lock().unwrap().clone()
    }

    /// The value of header `name` in every request that sent it as text, in
    /// the order the requests arrived: the cookies or credentials a client
    /// sent, for example.
    #[must_use]
    pub fn header_values(&self, name: &str) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|seen| seen.header(name).map(str::to_string))
            .collect()
    }
}

struct Inner {
    data: Bytes,
    config: Mutex<Config>,
    stats: Arc<Stats>,
    /// `true` while answers may go out; see [`TestServer::hold`].
    open: watch::Sender<bool>,
    /// What bodies may send; see [`TestServer::hold_bodies_after`].
    body_gate: Arc<ByteGate>,
    /// The path of every request so far, answered or not, in the order they arrived.
    arrived: watch::Sender<Vec<String>>,
}

/// A running server; it stops with the test's runtime.
pub struct TestServer {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    /// The bytes every path serves.
    pub data: Bytes,
    /// What the server has done so far.
    pub stats: Arc<Stats>,
    inner: Arc<Inner>,
}

impl TestServer {
    /// Serves `data` at every path of a free port on 127.0.0.1.
    pub async fn start(data: Vec<u8>, config: Config) -> Self {
        let data = Bytes::from(data);
        let stats = Arc::new(Stats::default());
        let inner = Arc::new(Inner {
            data: data.clone(),
            config: Mutex::new(config),
            stats: stats.clone(),
            open: watch::Sender::new(true),
            body_gate: Arc::default(),
            arrived: watch::Sender::new(Vec::new()),
        });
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
            data,
            stats,
            inner,
        }
    }

    /// The URL of `path` on this server; a leading `/` is optional.
    #[must_use]
    pub fn url(&self, path: &str) -> Url {
        Url::parse(&format!("{}{}", self.base, path_key(path))).unwrap()
    }

    /// Changes the configuration for the requests that follow.
    pub fn configure(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.inner.config.lock().unwrap());
    }

    /// Holds every answer from now on: requests are taken, and counted by
    /// [`arrived`](Self::arrived), but none is answered until
    /// [`release`](Self::release). For a test that acts while a client waits
    /// for the server.
    pub fn hold(&self) {
        self.inner.open.send_replace(false);
    }

    /// Lets held answers, and every later one, go out.
    pub fn release(&self) {
        self.inner.open.send_replace(true);
    }

    /// Holds every body from now on: answers send their headers and then wait for [`release_bodies`](Self::release_bodies). For a test that acts once a client has read the headers, and before it can finish.
    pub fn hold_bodies(&self) {
        self.hold_bodies_after(0);
    }

    /// Lets bodies send `bytes` more in all, then holds them until [`release_bodies`](Self::release_bodies). For a test that acts once a client has that much, and before it can finish.
    pub fn hold_bodies_after(&self, bytes: u64) {
        self.inner.body_gate.hold_after(bytes);
    }

    /// Waits until no body is being served. The server notices a client that left only some time after, and until then its body takes from what [`hold_bodies_after`](Self::hold_bodies_after) lets out, so a test that opens the gate after a client dropped an answer waits here first.
    ///
    /// # Panics
    ///
    /// When a body is still being served after [`PATIENCE`].
    pub async fn wait_until_no_bodies(&self) {
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while self.inner.stats.current.load(Ordering::SeqCst) > 0 {
            assert!(
                tokio::time::Instant::now() < deadline,
                "a body was still being served after {PATIENCE:?}"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Lets held bodies, and every later one, go out.
    pub fn release_bodies(&self) {
        self.inner.body_gate.open();
    }

    /// How many requests for `path` (a leading `/` is optional) have arrived so far,
    /// answered, held or still being answered.
    #[must_use]
    pub fn arrived(&self, path: &str) -> usize {
        let key = path_key(path);
        self.inner
            .arrived
            .borrow()
            .iter()
            .filter(|p| **p == key)
            .count()
    }

    /// Waits until a request for `path` (a leading `/` is optional) has arrived,
    /// held or not.
    ///
    /// # Panics
    ///
    /// When none arrives within `patience`.
    pub async fn wait_for_request(&self, path: &str, patience: Duration) {
        self.wait_for_requests(path, 1, patience).await;
    }

    /// Waits until `count` requests for `path` (a leading `/` is optional) have arrived,
    /// held or not.
    ///
    /// # Panics
    ///
    /// When fewer arrive within `patience`.
    pub async fn wait_for_requests(&self, path: &str, count: usize, patience: Duration) {
        let key = path_key(path);
        let mut arrived = self.inner.arrived.subscribe();
        let enough = |paths: &Vec<String>| paths.iter().filter(|p| **p == key).count() >= count;
        let seen = tokio::time::timeout(patience, arrived.wait_for(enough)).await;
        assert!(
            matches!(seen, Ok(Ok(_))),
            "the server saw fewer than {count} requests for {path} within {patience:?}"
        );
    }

    /// Runs `client` with bodies held until `count` requests for `path` have arrived, so that many connections overlap however the machine is loaded.
    pub async fn hold_until_joined<T>(
        &self,
        path: &str,
        count: usize,
        client: impl Future<Output = T>,
    ) -> T {
        self.hold_bodies();
        let release = async {
            self.wait_for_requests(path, count, crate::PATIENCE).await;
            self.release_bodies();
        };
        tokio::join!(client, release).0
    }

    /// The requests for `path` (a leading `/` is optional) answered so far, oldest
    /// first.
    #[must_use]
    pub fn seen_at(&self, path: &str) -> Vec<Seen> {
        let key = path_key(path);
        self.stats
            .seen()
            .into_iter()
            .filter(|seen| seen.path == key)
            .collect()
    }
}

/// One request being answered.
struct Request<'a> {
    inner: &'a Inner,
    config: Config,
    /// Its sequence number; 0 is the first.
    index: usize,
    /// When it arrived, by the monotonic and by the wall clock.
    arrived: (Instant, SystemTime),
    peer: SocketAddr,
    path: String,
    headers: HeaderMap,
}

impl Request<'_> {
    /// Logs the request with the status of its answer, and returns the count of the answer's body bytes sent.
    fn log(&self, status: StatusCode) -> Arc<AtomicU64> {
        let (at, wall) = self.arrived;
        let sent = Arc::new(AtomicU64::new(0));
        self.inner.stats.log.lock().unwrap().push(Seen {
            at,
            wall,
            path: self.path.clone(),
            headers: self.headers.clone(),
            status: status.as_u16(),
            peer: self.peer,
            sent: sent.clone(),
        });
        sent
    }

    fn len(&self) -> u64 {
        self.inner.data.len() as u64
    }
}

async fn serve(
    State(inner): State<Arc<Inner>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let request = Request {
        config: inner.config.lock().unwrap().clone(),
        index: inner.stats.requests.fetch_add(1, Ordering::SeqCst),
        arrived: (Instant::now(), SystemTime::now()),
        inner: &inner,
        peer,
        path: uri.path().to_string(),
        headers,
    };
    inner
        .arrived
        .send_modify(|paths| paths.push(request.path.clone()));
    // `inner` owns the sender, so the wait ends only with a release.
    inner.open.subscribe().wait_for(|open| *open).await.unwrap();
    match turn_away(&request).await {
        Some(response) => response,
        None => serve_file(&request),
    }
}

/// The answer for a request the configuration turns away before the file:
/// refused by path, too large, redirected, hanging or busy. A request that is
/// not turned away waits out `answer_delay` here.
async fn turn_away(request: &Request<'_>) -> Option<Response> {
    let config = &request.config;
    if let Some(&(_, status)) = config
        .refuse_paths
        .iter()
        .find(|(path, _)| *path == request.path)
    {
        let status = StatusCode::from_u16(status).unwrap();
        request.log(status);
        return Some(empty(Response::builder().status(status)));
    }
    if let Some(max) = config.max_range
        && asks_too_much(&request.headers, max)
    {
        request.log(StatusCode::FORBIDDEN);
        return Some(empty(Response::builder().status(StatusCode::FORBIDDEN)));
    }
    if let Some((path, location)) = &config.redirect
        && request.path == *path
    {
        request.log(StatusCode::FOUND);
        let builder = Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, location);
        return Some(empty(builder));
    }
    if let Some(hang) = &config.hang
        && hang.contains(&request.index)
    {
        request.log(StatusCode::REQUEST_TIMEOUT);
        std::future::pending::<()>().await;
    }
    if let Some(busy) = &config.busy
        && busy.requests.contains(&request.index)
    {
        let status = StatusCode::from_u16(busy.status).unwrap();
        request.log(status);
        let mut builder = Response::builder().status(status);
        if let Some(retry_after) = &busy.retry_after {
            builder = builder.header(header::RETRY_AFTER, retry_after);
        }
        return Some(empty(builder));
    }
    if let Some(delay) = config.answer_delay {
        tokio::time::sleep(delay).await;
    }
    None
}

/// The file, or the part of it the request asked for.
fn serve_file(request: &Request<'_>) -> Response {
    let config = &request.config;
    let len = request.len();
    let mut builder = file_headers(config);
    let mut status = StatusCode::OK;
    let range = if config.ranges {
        parse_range(&request.headers, len)
    } else {
        None
    };
    let (start, end) = match range {
        Some((start, _)) if start >= len => {
            request.log(StatusCode::RANGE_NOT_SATISFIABLE);
            let builder = builder
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{len}"));
            return empty(builder);
        }
        Some((start, end)) => {
            let end = match config.short_first {
                Some(cap) if request.index == 0 => end.min(start + cap),
                _ => end,
            };
            status = StatusCode::PARTIAL_CONTENT;
            let total = if config.unknown_total {
                "*".to_string()
            } else {
                len.to_string()
            };
            builder = builder.status(status).header(
                header::CONTENT_RANGE,
                format!("bytes {start}-{}/{total}", end - 1),
            );
            (start, end)
        }
        None => (0, len),
    };
    if !config.omit_length {
        builder = builder.header(header::CONTENT_LENGTH, end - start);
    }

    let counters = request.inner.stats.clone();
    let limit = config.max_connections.map_or(usize::MAX, |(n, _)| n);
    let Some(now) = admit(&counters.current, limit) else {
        return refuse(request, builder, status);
    };
    counters.max_concurrent.fetch_max(now, Ordering::SeqCst);
    let live = Live(counters);
    let sent = request.log(status);
    builder
        .body(Body::from_stream(body(request, start..end, live, sent)))
        .unwrap()
}

/// The headers every answer with the file carries.
fn file_headers(config: &Config) -> response::Builder {
    let mut builder = Response::builder();
    if config.ranges {
        builder = builder.header(header::ACCEPT_RANGES, "bytes");
    }
    if let Some(etag) = &config.etag {
        builder = builder.header(header::ETAG, etag);
    }
    if let Some(disposition) = &config.content_disposition {
        builder = builder.header(header::CONTENT_DISPOSITION, disposition);
    }
    if let Some(content_type) = &config.content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder
}

/// Turns away a request over the connection limit, the way `max_connections` says.
fn refuse(request: &Request<'_>, builder: response::Builder, status: StatusCode) -> Response {
    let config = &request.config;
    request.inner.stats.refused.fetch_add(1, Ordering::SeqCst);
    if let Some((_, Refuse::Status(code))) = config.max_connections {
        let busy = StatusCode::from_u16(code).unwrap();
        request.log(busy);
        let mut refusal = Response::builder().status(busy);
        if let Some(retry_after) = &config.refuse_retry_after {
            refusal = refusal.header(header::RETRY_AFTER, retry_after);
        }
        return empty(refusal);
    }
    // Headers go out, then the body fails at once: hyper resets the connection.
    request.log(status);
    let reset = futures_util::stream::once(async {
        Err::<Bytes, _>(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "connection limit reached",
        ))
    });
    builder.body(Body::from_stream(reset)).unwrap()
}

/// The body for bytes `range` of the file, throttled and broken off as configured.
fn body(
    request: &Request<'_>,
    range: Range<u64>,
    live: Live,
    sent_here: Arc<AtomicU64>,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + use<> {
    let config = &request.config;
    let abort_after = config
        .drop_first
        .and_then(|(n, after)| (request.index < n).then_some(after));
    let chunk = config
        .per_connection_bps
        .map_or(UNTHROTTLED_CHUNK, throttled_chunk);
    let pause = config
        .per_connection_bps
        .map(|bps| time_to_send(chunk as u64, bps));
    let data = request.inner.data.clone();
    let held = config.hold_bodies_from == Some(range.start);
    let end = range.end;
    let body_gate = request.inner.body_gate.clone();
    futures_util::stream::unfold((range.start, 0u64, live), move |(pos, sent, live)| {
        let data = data.clone();
        let sent_here = sent_here.clone();
        let body_gate = body_gate.clone();
        async move {
            if pos >= end {
                return None;
            }
            if held {
                std::future::pending::<()>().await;
            }
            if let Some(after) = abort_after
                && sent >= after
            {
                live.0.disconnects.fetch_add(1, Ordering::SeqCst);
                let err =
                    std::io::Error::new(std::io::ErrorKind::ConnectionReset, "injected disconnect");
                return Some((Err(err), (end, sent, live)));
            }
            if let Some(pause) = pause {
                tokio::time::sleep(pause).await;
            }
            let until_abort = abort_after.map_or(u64::MAX, |after| after - sent);
            let wanted = (chunk as u64).min(end - pos).min(until_abort);
            let next = pos + body_gate.take(wanted).await;
            let bytes = data.slice(index(pos)..index(next));
            sent_here.fetch_add(bytes.len() as u64, Ordering::SeqCst);
            Some((Ok(bytes), (next, sent + (next - pos), live)))
        }
    })
}

/// How many more bytes a server may send: without limit, or a count that holds what comes after it until the test opens the gate.
#[derive(Debug)]
pub(crate) struct ByteGate(watch::Sender<Option<u64>>);

impl Default for ByteGate {
    fn default() -> Self {
        Self(watch::Sender::new(None))
    }
}

impl ByteGate {
    pub(crate) fn hold_after(&self, bytes: u64) {
        self.0.send_replace(Some(bytes));
    }

    pub(crate) fn open(&self) {
        self.0.send_replace(None);
    }

    /// Waits until some of `wanted` bytes may go out, and returns how many.
    pub(crate) async fn take(&self, wanted: u64) -> u64 {
        let mut changes = self.0.subscribe();
        loop {
            let mut granted = 0;
            self.0.send_if_modified(|left| {
                granted = left.map_or(wanted, |left| left.min(wanted));
                if let Some(left) = left {
                    *left -= granted;
                }
                false
            });
            if granted > 0 {
                return granted;
            }
            // `self` holds the sender, so the wait cannot end in an error.
            let (Ok(_) | Err(_)) = changes
                .wait_for(|left| left.is_none_or(|left| left > 0))
                .await;
        }
    }
}

/// How much of the body a connection throttled to `bps` bytes per second
/// sends at once.
pub(crate) fn throttled_chunk(bps: u64) -> usize {
    usize::try_from((bps / THROTTLE_STEPS_PER_SECOND).max(MIN_THROTTLED_CHUNK)).unwrap()
}

/// `bytes`, sent at `bps` bytes per second in pieces of [`throttled_chunk`].
pub(crate) fn throttled(
    bytes: Bytes,
    bps: u64,
) -> impl futures_util::Stream<Item = std::io::Result<Bytes>> + use<> {
    let chunk = throttled_chunk(bps);
    let pause = time_to_send(chunk as u64, bps);
    futures_util::stream::unfold(bytes, move |mut rest| async move {
        if rest.is_empty() {
            return None;
        }
        tokio::time::sleep(pause).await;
        let piece = rest.split_to(chunk.min(rest.len()));
        Some((Ok(piece), rest))
    })
}

/// How long `bytes` take at `bps` bytes per second.
pub(crate) fn time_to_send(bytes: u64, bps: u64) -> Duration {
    let nanos = u128::from(bytes) * NANOS_PER_SECOND / u128::from(bps.max(1));
    Duration::from_nanos(u64::try_from(nanos).unwrap())
}

/// `path` as the servers see it in a request: with exactly one leading `/`, so
/// helpers take a path with or without one.
pub(crate) fn path_key(path: &str) -> String {
    format!("/{}", path.trim_start_matches('/'))
}

/// A position in the served buffer as an index into it.
pub(crate) fn index(position: u64) -> usize {
    usize::try_from(position).unwrap()
}

fn empty(builder: response::Builder) -> Response {
    builder.body(Body::empty()).unwrap()
}

/// `bytes=a-b` or `bytes=a-` as a half-open range within `len`.
pub(crate) fn parse_range(headers: &HeaderMap, len: u64) -> Option<(u64, u64)> {
    let (start, last) = asked_range(headers)?;
    let end = last.map_or(len, |last| last.saturating_add(1).min(len));
    Some((start, end))
}

/// The first byte and, when it names one, the last of a `Range` header.
pub(crate) fn asked_range(headers: &HeaderMap) -> Option<(u64, Option<u64>)> {
    read_range(std::str::from_utf8(headers.get(header::RANGE)?.as_bytes()).ok()?)
}

fn read_range(value: &str) -> Option<(u64, Option<u64>)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = if last.is_empty() {
        None
    } else {
        Some(last.parse().ok()?)
    };
    Some((first.parse().ok()?, last))
}

/// Decrements the concurrency gauge when the response body is dropped.
struct Live(Arc<Stats>);

impl Drop for Live {
    fn drop(&mut self) {
        self.0.current.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Counts one more body being served unless `limit` are already being served.
/// Returns the new count.
fn admit(current: &AtomicUsize, limit: usize) -> Option<usize> {
    let mut now = current.load(Ordering::SeqCst);
    loop {
        if now >= limit {
            return None;
        }
        match current.compare_exchange(now, now + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Some(now + 1),
            Err(actual) => now = actual,
        }
    }
}

/// Whether a request asks for more than `max` bytes, for a range with no end,
/// or for no range at all.
fn asks_too_much(headers: &HeaderMap, max: u64) -> bool {
    match asked_range(headers) {
        Some((start, Some(last))) => last < start || last - start + 1 > max,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, ErrorKind};
    use std::sync::atomic::Ordering;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    use super::{Config, PATIENCE, TestServer, path_key};

    /// A body its client does not read takes all the gate lets out, leaving nothing for a client that does; the wait outlasts it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_body_nobody_reads_takes_what_the_gate_lets_out() {
        let server = TestServer::start(vec![7; 256 * 1024], Config::default()).await;
        server.hold_bodies();
        let url = server.url("file");
        let mut stream = TcpStream::connect((url.host_str().unwrap(), url.port().unwrap()))
            .await
            .unwrap();
        stream
            .write_all(
                b"GET /file HTTP/1.1
Host: test

",
            )
            .await
            .unwrap();
        server.wait_for_request("file", PATIENCE).await;
        let mut head = [0; 1];
        stream.read_exact(&mut head).await.unwrap();

        server.hold_bodies_after(1024);
        let deadline = tokio::time::Instant::now() + PATIENCE;
        while *server.inner.body_gate.0.borrow() != Some(0) {
            assert!(tokio::time::Instant::now() < deadline, "nothing took it");
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        drop(stream);
        server.wait_until_no_bodies().await;
    }

    /// Asks `server` for a file and reads until it ends the answer, whole or broken off.
    async fn ask(server: &TestServer) -> (Vec<u8>, io::Result<usize>) {
        let url = server.url("file");
        let address = (url.host_str().unwrap(), url.port().unwrap());
        let mut stream = TcpStream::connect(address).await.unwrap();
        stream
            .write_all(b"GET /file HTTP/1.1\r\nHost: test\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut answer = Vec::new();
        let ended = tokio::time::timeout(PATIENCE, stream.read_to_end(&mut answer))
            .await
            .expect("the response must close, not stall");
        (answer, ended)
    }

    #[tokio::test]
    async fn drop_first_breaks_off_after_exactly_the_bytes_it_names() {
        let config = Config {
            drop_first: Some((1, 1000)),
            ..Config::default()
        };
        let server = TestServer::start(vec![7; 10_000], config).await;
        let (cut_off, ended) = ask(&server).await;
        if let Err(error) = ended {
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                ),
                "an unexpected read error: {error}"
            );
        }
        assert!(
            cut_off.len() < server.data.len(),
            "the first answer was not cut off"
        );

        let (whole, ended) = ask(&server).await;
        ended.unwrap();
        assert!(whole.starts_with(b"HTTP/1.1 200 OK\r\n"));
        let header_end = whole
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        assert_eq!(&whole[header_end + 4..], server.data);

        let sent: Vec<_> = server.stats.seen().iter().map(super::Seen::sent).collect();
        assert_eq!(sent, [1000, 10_000]);
        assert_eq!(server.stats.disconnects.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_path_has_one_leading_slash_however_it_is_given() {
        assert_eq!(path_key("a/b.bin"), "/a/b.bin");
        assert_eq!(path_key("/a/b.bin"), "/a/b.bin");
        assert_eq!(path_key("//a"), "/a");
        assert_eq!(path_key(""), "/");
    }
}
