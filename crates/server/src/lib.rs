//! Serves one client connection (D14). The first call must be `hello`; the connection then
//! speaks the newest version both sides have (D32) and gets only that version's events and
//! error codes. Requests run side by side, so a slow capture never holds up a withdrawal;
//! responses match requests by id only, and one task writes every frame. A browser that makes
//! page reads (D282) gets their requests on its own connection only, and its answers are taken in
//! the order they came, before any other request of the connection runs.

use std::io;
use std::sync::Arc;
use wirecatch_product::PRODUCT_NAME;

use serde_json::Value;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Semaphore, mpsc};
use tracing::{debug, warn};
use wirecatch_protocol::MIN_PROTOCOL_VERSION;
use wirecatch_protocol::frame::{self, FrameError, MAX_FRAME_LEN};
use wirecatch_protocol::page_read::PageReads;
use wirecatch_protocol::version::{VersionError, VersionRange};
use wirecatch_protocol::wire::{
    Call, CallMethod, ClientKind, ErrorCode, Event, Hello, HelloReply, Message, Outcome,
    ProtocolError, Reply, RequestHead, UNKNOWN_REQUEST_ID,
};

use wirecatch_core::{Manager, SessionClaim};
use wirecatch_engine::units::KIB_USIZE;

/// A request beyond this gets an error at once, so a client cannot pile up work.
pub const MAX_REQUESTS_IN_FLIGHT: usize = 64;

const READ_CHUNK: usize = 16 * KIB_USIZE;

/// `Ok` when the client goes away or is refused; an error only when the stream fails.
pub async fn serve_connection<S>(manager: Manager, mut stream: S) -> io::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let mut frames = FrameReader::default();
    let Some((id, hello, version)) = handshake(&mut frames, &mut stream).await? else {
        return Ok(());
    };
    // Subscribed before the hello is answered: a client told it is connected gets every
    // change made from then on, even one made before this task runs again.
    let mut events = manager.subscribe_events();
    // Released when this returns, however it returns: a session no connection names ends (D280).
    let mut claim = PrivateClaim {
        manager: &manager,
        claims: Vec::new(),
    };
    claim.name(hello.private_session.as_deref());
    let (reader, mut page_reads) = match hello.page_reads.clone() {
        Some(reads) => {
            let (reader, events) = manager.connect_page_reader(reads.profile);
            (Some(reader), Some(events))
        }
        None => (None, None),
    };
    send(&mut stream, ok(id, hello_reply(version)), version).await?;
    debug!(
        client = ?hello.client,
        client_version = %hello.client_version,
        protocol_version = version,
        "client connected"
    );

    // Request tasks hand their responses back here, to be written by this task.
    let (responder, mut responses) = mpsc::unbounded_channel::<Message>();
    let slots = Arc::new(Semaphore::new(MAX_REQUESTS_IN_FLIGHT));
    loop {
        tokio::select! {
            frame = frames.next(&mut stream) => {
                let reply = match frame? {
                    None => break,
                    Some(Frame::TooLarge(len)) => Some(too_large(len)),
                    Some(Frame::Body(body)) => match parse_request(&body, version) {
                        // An answer's parts must stay in order, so they are taken here, not in a task of their own.
                        Ok((id, call)) if reader.as_ref().is_some_and(|r| r.take(&call)) => {
                            Some(ok(id, Reply::Done))
                        }
                        Ok((id, mut call)) => {
                            claim.follow(&call);
                            from_profile(&mut call, hello.page_reads.as_ref());
                            start_request(&manager, &slots, &responder, version, id, call)
                        }
                        Err(reply) => Some(*reply),
                    },
                };
                if let Some(reply) = reply {
                    send(&mut stream, reply, version).await?;
                }
            }
            Some(response) = responses.recv() => send(&mut stream, response, version).await?,
            Some(event) = next_page_read(&mut page_reads) => send(&mut stream, Message::Event { event }, version).await?,
            event = events.recv() => match event {
                Ok(event) => send(&mut stream, Message::Event { event }, version).await?,
                Err(RecvError::Lagged(missed)) => {
                    // Events were dropped; send the current state so the client is correct again.
                    warn!(missed, "client fell behind on events; resending current state");
                    for event in snapshot(&manager) {
                        send(&mut stream, Message::Event { event }, version).await?;
                    }
                }
                // Never happens while this holds the manager; the match needs the arm.
                Err(RecvError::Closed) => return Ok(()),
            },
        }
    }
    // The client has stopped sending; answer what it already asked, then close.
    drop(responder);
    while let Some(response) = responses.recv().await {
        send(&mut stream, response, version).await?;
    }
    drop(claim);
    drop(reader);
    Ok(())
}

/// Names on a download this connection hands over the browser profile its hello named, whatever the client wrote: a download's page reads go through that profile alone (D282).
fn from_profile(call: &mut Call, page_reads: Option<&PageReads>) {
    if let Call::AddDownload(capture) = call
        && let Some(route) = capture.browser_route.as_deref_mut()
    {
        route.profile = page_reads.map(|reads| reads.profile.clone());
    }
}

/// The next page read event for this connection's browser; never, for a connection that makes none.
async fn next_page_read(events: &mut Option<mpsc::UnboundedReceiver<Event>>) -> Option<Event> {
    match events {
        Some(events) => events.recv().await,
        None => std::future::pending().await,
    }
}

/// The private sessions a connection named, released when the connection ends.
struct PrivateClaim<'a> {
    manager: &'a Manager,
    claims: Vec<(String, SessionClaim)>,
}

impl PrivateClaim<'_> {
    /// Claims the session `call` names, and lets go of one it says ended.
    fn follow(&mut self, call: &Call) {
        if let Call::PrivateSessionEnded(ended) = call {
            self.claims.retain(|(named, _)| *named != ended.id);
        }
        self.name(private_session_of(call));
    }

    /// A session first named after the hello is claimed too: a browser that connected before its
    /// first private window opened still has the session end when the connection does.
    fn name(&mut self, session: Option<&str>) {
        let Some(session) = session else { return };
        if self.claims.iter().any(|(named, _)| named == session) {
            return;
        }
        let claim = self.manager.claim_private_session(Some(session));
        self.claims.push((session.to_owned(), claim));
    }
}

impl Drop for PrivateClaim<'_> {
    fn drop(&mut self) {
        for (_, claim) in self.claims.drain(..) {
            self.manager.release_private_session(claim);
        }
    }
}

/// The private session a call names, if any.
fn private_session_of(call: &Call) -> Option<&str> {
    match call {
        Call::CheckDownload(check) => check.private_session.as_deref(),
        Call::AddDownload(capture) => capture
            .browser_route
            .as_deref()
            .and_then(|route| route.private_session.as_deref()),
        _ => None,
    }
}

/// The error response to send instead when the connection has its most requests in flight.
fn start_request(
    manager: &Manager,
    slots: &Arc<Semaphore>,
    responder: &mpsc::UnboundedSender<Message>,
    version: u32,
    id: u64,
    call: Call,
) -> Option<Message> {
    let Ok(slot) = slots.clone().try_acquire_owned() else {
        return Some(error(
            id,
            ErrorCode::LimitReached,
            format!(
                "The app is already working on {MAX_REQUESTS_IN_FLIGHT} requests from this connection at once. Wait for some answers, then send this again."
            ),
        ));
    };
    let (manager, responder) = (manager.clone(), responder.clone());
    // Not tied to the connection: a request the client stops waiting for still
    // finishes, so the manager is never left halfway through a change.
    tokio::spawn(async move {
        let outcome = handle(&manager, version, call).await;
        if responder.send(Message::Response { id, outcome }).is_err() {
            debug!(id, "the client left before its answer was ready");
        }
        drop(slot);
    });
    None
}

/// `None` after telling the client why its first frame is refused.
async fn handshake<S>(
    frames: &mut FrameReader,
    stream: &mut S,
) -> io::Result<Option<(u64, Hello, u32)>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    let refusal = match frames.next(stream).await? {
        None => return Ok(None),
        Some(Frame::TooLarge(len)) => too_large(len),
        Some(Frame::Body(body)) => match parse_hello(&body) {
            Ok((id, hello)) => match hello
                .versions()
                .and_then(|theirs| VersionRange::THIS_BUILD.agree(theirs))
            {
                Ok(version) => return Ok(Some((id, hello, version))),
                Err(refused) => version_refusal(id, &hello, refused),
            },
            Err(refusal) => *refusal,
        },
    };
    // Until the versions are agreed, the client is sent only what the oldest version has.
    send(stream, refusal, MIN_PROTOCOL_VERSION).await?;
    Ok(None)
}

/// Any other first request, known to the app or not, is told that hello comes first.
fn parse_hello(body: &[u8]) -> Result<(u64, Hello), Box<Message>> {
    let first_must_be_hello = |id| {
        Box::new(error(
            id,
            ErrorCode::InvalidRequest,
            "The first message must be hello. Update the extension or the app so both use the same version.".into(),
        ))
    };
    match frame::decode::<Message>(body) {
        Ok(Message::Request {
            id,
            call: Call::Hello(hello),
        }) => Ok((id, hello)),
        Ok(Message::Request { id, .. }) => Err(first_must_be_hello(id)),
        Ok(Message::Response { id, .. }) => Err(Box::new(not_a_request(id))),
        Ok(Message::Event { .. }) => Err(Box::new(not_a_request(UNKNOWN_REQUEST_ID))),
        Err(e) => match RequestHead::read(body) {
            Some(head) if head.method != CallMethod::Hello => Err(first_must_be_hello(head.id)),
            head => Err(Box::new(not_understood(
                head.map_or_else(|| readable_id(body), |head| head.id),
                &e,
            ))),
        },
    }
}

async fn handle(manager: &Manager, version: u32, call: Call) -> Outcome {
    let result = match call {
        // A connection keeps the version its first hello agreed on.
        Call::Hello(_) => Ok(hello_reply(version)),
        Call::AddDownload(capture) => manager
            .add_capture(*capture)
            .await
            .map(Reply::DownloadAdded),
        Call::WithdrawDownload(request) => manager
            .withdraw_capture(&request.handover_id)
            .map(Reply::Withdrawn),
        Call::ListQueues => Ok(Reply::Queues(manager.queue_summaries())),
        Call::PauseAll => manager.pause_all().map(|()| Reply::Done),
        Call::ResumeAll => manager.resume_all().map(|()| Reply::Done),
        Call::ShowWindow => {
            manager.request_window();
            Ok(Reply::Done)
        }
        Call::ShowBrowserSettings => {
            manager.request_browser_settings();
            Ok(Reply::Done)
        }
        Call::NoticeShown(shown) => {
            manager.notice_shown(shown.id);
            Ok(Reply::Done)
        }
        Call::NoticePressed(pressed) => {
            manager.notice_pressed(pressed);
            Ok(Reply::Done)
        }
        Call::OpenLinks(open) => {
            manager.request_links(open.links);
            Ok(Reply::Done)
        }
        Call::GetShellConfig => Ok(Reply::ShellConfig(Box::new(manager.shell_config()))),
        Call::GetOptions => Ok(Reply::Options(Box::new(manager.options()))),
        Call::SetOption(set) => manager
            .set_option(set)
            .map(|options| Reply::Options(Box::new(options))),
        Call::InvokeAction(action) => manager.invoke_action(&action).map(|()| Reply::Done),
        Call::PageOptions(query) => manager.page_options(&query).map(Reply::PageOptions),
        Call::CheckDownload(check) => Ok(Reply::DownloadCheck(manager.check_download(&check))),
        Call::PrivateSessionEnded(ended) => {
            manager.end_private_session(&ended.id);
            Ok(Reply::Done)
        }
        // From a connection that makes no page reads: there is no read to go to.
        Call::PageReadPart(_) | Call::PageReadAnswered(_) | Call::PageReadFailed(_) => {
            Ok(Reply::Done)
        }
    };
    match result {
        Ok(reply) => Outcome::Ok(reply),
        Err(e) => Outcome::Err(e.to_protocol()),
    }
}

fn hello_reply(version: u32) -> Reply {
    Reply::Hello(HelloReply {
        app_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: version,
    })
}

fn parse_request(body: &[u8], version: u32) -> Result<(u64, Call), Box<Message>> {
    match frame::decode::<Message>(body) {
        Ok(Message::Request { id, call }) if call.method().is_in(version) => Ok((id, call)),
        Ok(Message::Request { id, call }) => {
            let method = call.method();
            debug!(
                id,
                ?method,
                version,
                "refused a call newer than the connection"
            );
            Err(Box::new(unsupported_call(id, method)))
        }
        Ok(Message::Response { id, .. }) => Err(Box::new(not_a_request(id))),
        Ok(Message::Event { .. }) => Err(Box::new(not_a_request(UNKNOWN_REQUEST_ID))),
        Err(e) => match RequestHead::read(body) {
            Some(head) if !head.method.is_in(version) => {
                debug!(
                    id = head.id,
                    version, "refused a call this app does not have: {e}"
                );
                Err(Box::new(unsupported_call(head.id, head.method)))
            }
            // Answer with the request's id if at least that much is readable.
            head => Err(Box::new(not_understood(
                head.map_or_else(|| readable_id(body), |head| head.id),
                &e,
            ))),
        },
    }
}

fn not_understood(id: u64, e: &FrameError) -> Message {
    error(
        id,
        ErrorCode::InvalidRequest,
        format!(
            "The app did not understand this message ({e}). Update the extension or the app so both use the same version."
        ),
    )
}

fn readable_id(body: &[u8]) -> u64 {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("id").and_then(Value::as_u64))
        .unwrap_or(UNKNOWN_REQUEST_ID)
}

/// A call this app lacks may come from a newer app; one newer than the agreed version should
/// not have been sent. The answer says which.
fn unsupported_call(id: u64, method: CallMethod) -> Message {
    let message = if method == CallMethod::Unknown {
        format!(
            "This version of the {PRODUCT_NAME} app cannot do what was asked, so it did nothing. Everything else still works, and updating the {PRODUCT_NAME} app may add it."
        )
    } else {
        format!(
            "The connection to the {PRODUCT_NAME} app speaks an older protocol version, which cannot do what was asked, so nothing was done. Everything else still works."
        )
    };
    error(id, ErrorCode::UnsupportedCall, message)
}

fn snapshot(manager: &Manager) -> [Event; 3] {
    [
        Event::ShellConfigChanged(Box::new(manager.shell_config())),
        Event::QueuesChanged(manager.queue_summaries()),
        Event::OptionsChanged(Box::new(manager.options())),
    ]
}

/// Says which side to update.
fn version_refusal(id: u64, hello: &Hello, refused: VersionError) -> Message {
    let client = match hello.client {
        ClientKind::Extension => "browser extension".to_owned(),
        ClientKind::Bridge => "browser connector".to_owned(),
        ClientKind::Cli => "command-line tool".to_owned(),
        ClientKind::App => format!("copy of {PRODUCT_NAME} being opened"),
    };
    let (code, message) = match refused {
        VersionError::Empty { oldest, newest } => (
            ErrorCode::InvalidRequest,
            format!(
                "The {client} named protocol versions {oldest} to {newest}, which is no range. Update the {client}."
            ),
        ),
        VersionError::PeerTooOld { peer, ours } => (
            ErrorCode::UnsupportedVersion,
            format!(
                "The {client} is too old for this {PRODUCT_NAME} app: it supports protocol versions up to {}, and the app needs {} or newer. Update the {client}.",
                peer.newest(),
                ours.oldest(),
            ),
        ),
        VersionError::PeerTooNew { peer, ours } => (
            ErrorCode::UnsupportedVersion,
            format!(
                "The {client} is newer than this {PRODUCT_NAME} app: it needs protocol version {} or newer, and the app speaks up to {}. Update the {PRODUCT_NAME} app.",
                peer.oldest(),
                ours.newest(),
            ),
        ),
    };
    error(id, code, message)
}

fn too_large(len: usize) -> Message {
    error(
        UNKNOWN_REQUEST_ID,
        ErrorCode::InvalidRequest,
        format!(
            "A message of {len} bytes is larger than the {MAX_FRAME_LEN} byte limit, so it was skipped. Send less data in one message."
        ),
    )
}

fn not_a_request(id: u64) -> Message {
    error(
        id,
        ErrorCode::InvalidRequest,
        "Only requests can be sent to the app.".into(),
    )
}

fn ok(id: u64, reply: Reply) -> Message {
    Message::Response {
        id,
        outcome: Outcome::Ok(reply),
    }
}

fn error(id: u64, code: ErrorCode, message: String) -> Message {
    Message::Response {
        id,
        outcome: Outcome::Err(ProtocolError { code, message }),
    }
}

/// Writes `message` as the connection's protocol `version` has it (D32): every message to
/// the client passes here, so none carries an event or error code newer than the client.
async fn send<S: AsyncWrite + Unpin>(
    stream: &mut S,
    message: Message,
    version: u32,
) -> io::Result<()> {
    let Some(message) = message.as_of(version) else {
        return Ok(());
    };
    frame::write_async(stream, &message)
        .await
        .map_err(|e| match e {
            FrameError::Io(e) => e,
            other => io::Error::other(other),
        })
}

#[derive(Debug, PartialEq, Eq)]
enum Frame {
    Body(Vec<u8>),
    /// Announced a body over the limit; the body is skipped without being stored.
    TooLarge(usize),
}

/// Its only await point is a cancel-safe read, so it can sit in a `select!` without losing
/// data. The unread rest (at most one partial frame) moves to the front only before a read.
#[derive(Debug, Default)]
struct FrameReader {
    buf: Vec<u8>,
    /// Where the unread part of `buf` starts.
    start: usize,
    /// Bytes of an oversized body still to throw away.
    skip: usize,
}

impl FrameReader {
    async fn next<R: AsyncRead + Unpin>(&mut self, reader: &mut R) -> io::Result<Option<Frame>> {
        loop {
            if let Some(frame) = self.take_frame() {
                return Ok(Some(frame));
            }
            self.compact();
            self.buf.reserve(READ_CHUNK);
            if reader.read_buf(&mut self.buf).await? == 0 {
                if !self.buf.is_empty() {
                    debug!(bytes = self.buf.len(), "stream ended inside a frame");
                }
                return Ok(None);
            }
        }
    }

    fn take_frame(&mut self) -> Option<Frame> {
        if self.skip > 0 {
            let n = self.skip.min(self.buf.len() - self.start);
            self.start += n;
            self.skip -= n;
            if self.skip > 0 {
                return None;
            }
        }
        let unread = &self.buf[self.start..];
        let header: [u8; 4] = unread.get(..4)?.try_into().ok()?;
        match frame::body_len(header) {
            Ok(len) if unread.len() >= 4 + len => {
                let body = unread[4..4 + len].to_vec();
                self.start += 4 + len;
                Some(Frame::Body(body))
            }
            Ok(_) => None,
            Err(_) => {
                let len = u32::from_le_bytes(header) as usize;
                self.start += 4;
                self.skip = len;
                Some(Frame::TooLarge(len))
            }
        }
    }

    fn compact(&mut self) {
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(body: &[u8]) -> Vec<u8> {
        let mut out = frame::length_prefix(body.len()).unwrap().to_vec();
        out.extend_from_slice(body);
        out
    }

    #[tokio::test]
    async fn frames_split_across_reads_are_joined() {
        let mut bytes = framed(b"{\"a\":1}");
        bytes.extend(framed(b"[]"));
        let (mut client, mut server) = tokio::io::duplex(3);
        let writer = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            client.write_all(&bytes).await.unwrap();
        });
        let mut frames = FrameReader::default();
        assert_eq!(
            frames.next(&mut server).await.unwrap(),
            Some(Frame::Body(b"{\"a\":1}".to_vec()))
        );
        assert_eq!(
            frames.next(&mut server).await.unwrap(),
            Some(Frame::Body(b"[]".to_vec()))
        );
        writer.await.unwrap();
        assert_eq!(frames.next(&mut server).await.unwrap(), None);
    }

    #[tokio::test]
    async fn many_frames_from_one_read_are_taken_in_order() {
        use std::pin::Pin;
        use std::task::{Context, Poll};
        use tokio::io::ReadBuf;

        struct Reads<'a> {
            input: &'a [u8],
            count: usize,
        }
        impl AsyncRead for Reads<'_> {
            fn poll_read(
                mut self: Pin<&mut Self>,
                cx: &mut Context<'_>,
                buf: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                self.count += 1;
                Pin::new(&mut self.input).poll_read(cx, buf)
            }
        }

        let bytes: Vec<u8> = (0..2000u32)
            .flat_map(|i| framed(i.to_string().as_bytes()))
            .collect();
        let mut reader = Reads {
            input: &bytes,
            count: 0,
        };
        let mut frames = FrameReader::default();
        for i in 0..2000u32 {
            assert_eq!(
                frames.next(&mut reader).await.unwrap(),
                Some(Frame::Body(i.to_string().into_bytes()))
            );
            if i == 1 {
                assert_eq!(reader.count, 1, "the second frame was buffered");
            }
        }
        assert_eq!(frames.next(&mut reader).await.unwrap(), None);
    }

    #[tokio::test]
    async fn oversized_frames_are_skipped_and_reading_continues() {
        let len = MAX_FRAME_LEN + 10;
        // Over the limit, so `length_prefix` rightly refuses to write it.
        let mut bytes = u32::try_from(len).unwrap().to_le_bytes().to_vec();
        bytes.extend(std::iter::repeat_n(b'x', len));
        bytes.extend(framed(b"{}"));
        let mut reader = bytes.as_slice();
        let mut frames = FrameReader::default();
        assert_eq!(
            frames.next(&mut reader).await.unwrap(),
            Some(Frame::TooLarge(len))
        );
        assert_eq!(
            frames.next(&mut reader).await.unwrap(),
            Some(Frame::Body(b"{}".to_vec()))
        );
        assert!(frames.buf.capacity() < 2 * MAX_FRAME_LEN);
    }

    /// Every message to the client goes through `send`, which leaves out what the connection's
    /// version does not have.
    #[tokio::test]
    async fn sending_writes_only_what_the_connections_version_has() {
        let mut written = Vec::new();
        let event = Message::Event {
            event: Event::QueuesChanged(Vec::new()),
        };
        send(&mut written, event.clone(), 0).await.unwrap();
        assert!(
            written.is_empty(),
            "an event older clients cannot read was sent"
        );

        send(&mut written, event.clone(), MIN_PROTOCOL_VERSION)
            .await
            .unwrap();
        send(
            &mut written,
            unsupported_call(3, CallMethod::Unknown),
            MIN_PROTOCOL_VERSION,
        )
        .await
        .unwrap();
        let mut reader = written.as_slice();
        assert_eq!(frame::read_async(&mut reader).await.unwrap(), Some(event));
        let sent: Message = frame::read_async(&mut reader).await.unwrap().unwrap();
        assert!(
            matches!(
                sent,
                Message::Response {
                    id: 3,
                    outcome: Outcome::Err(ProtocolError {
                        code: ErrorCode::UnsupportedCall,
                        ..
                    })
                }
            ),
            "{sent:?}"
        );
        assert!(reader.is_empty(), "no extra messages");
    }

    /// A call the app lacks may come in a newer app; one newer than the connection should not
    /// have been sent. The answer says which.
    #[test]
    fn an_unsupported_call_says_which_side_lacks_it() {
        let message = |method| match unsupported_call(1, method) {
            Message::Response {
                outcome: Outcome::Err(error),
                ..
            } => {
                assert_eq!(error.code, ErrorCode::UnsupportedCall);
                error.message
            }
            other => panic!("not an error: {other:?}"),
        };
        assert!(message(CallMethod::Unknown).contains("updating the Wirecatch app"));
        assert!(message(CallMethod::ListQueues).contains("older protocol version"));
    }

    #[test]
    fn a_version_refusal_says_what_to_update() {
        let hello = Hello {
            client: ClientKind::Extension,
            client_version: "0.1.0".into(),
            protocol_version: 0,
            max_protocol_version: None,
            private_session: None,
            start_app: true,
            page_reads: None,
        };
        let refusal = |oldest, newest| {
            let refused = VersionRange::new(oldest, newest)
                .and_then(|theirs| VersionRange::THIS_BUILD.agree(theirs))
                .unwrap_err();
            match version_refusal(7, &hello, refused) {
                Message::Response {
                    id: 7,
                    outcome: Outcome::Err(error),
                } => error,
                other => panic!("not a refusal: {other:?}"),
            }
        };
        let newest = wirecatch_protocol::PROTOCOL_VERSION;
        let too_new = refusal(newest + 1, newest + 3);
        assert_eq!(too_new.code, ErrorCode::UnsupportedVersion);
        assert!(
            too_new.message.ends_with("Update the Wirecatch app."),
            "{}",
            too_new.message
        );
        let too_old = refusal(0, MIN_PROTOCOL_VERSION - 1);
        assert_eq!(too_old.code, ErrorCode::UnsupportedVersion);
        assert!(
            too_old.message.ends_with("Update the browser extension."),
            "{}",
            too_old.message
        );
        assert_eq!(refusal(2, 1).code, ErrorCode::InvalidRequest);
    }

    /// A download takes the browser profile its connection's hello named, not one the client wrote, and none from a connection that makes no page reads.
    #[test]
    fn a_download_takes_its_connections_profile() {
        let handed = |written: Option<&str>, hello: Option<&str>| {
            let mut capture = wirecatch_test_support::downloads::capture("https://example.com/v");
            capture.browser_route = Some(Box::new(wirecatch_protocol::extension::BrowserRoute {
                private_window: false,
                private_session: None,
                profile: written.map(Into::into),
                observed_page: None,
                page_redirect_urls: None,
                redirect_urls: Vec::new(),
            }));
            let mut call = Call::AddDownload(Box::new(capture));
            let reads = hello.map(|profile| PageReads {
                profile: profile.into(),
            });
            from_profile(&mut call, reads.as_ref());
            match call {
                Call::AddDownload(capture) => capture.browser_route.unwrap().profile,
                _ => unreachable!(),
            }
        };
        assert_eq!(handed(None, Some("p")).as_deref(), Some("p"));
        assert_eq!(handed(Some("other"), Some("p")).as_deref(), Some("p"));
        assert_eq!(handed(Some("other"), None), None);
    }
}
