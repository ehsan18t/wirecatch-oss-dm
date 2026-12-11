//! Fast, resumable HTTP, HTTPS, FTP and FTPS downloads over parallel connections.
//!
//! This is the download engine of Wirecatch, an open-source download manager. It downloads one file over several connections
//! at once, splits the largest remaining range whenever a connection frees up (so
//! no slow tail holds up the end), writes every byte straight to its final offset
//! on disk, and keeps a small resume file so an interrupted download continues
//! where it stopped, even after a crash. The URL's scheme picks the protocol;
//! everything else works the same for all of them.
//!
//! # Quick start
//!
//! Build a [`DownloadRequest`], hand it to [`download`](fn@download) with a [`Progress`] to
//! watch and a [`CancellationToken`] to pause with, and await the [`Outcome`]:
//!
//! ```
//! # fn local_test_server() -> wirecatch_engine::Url {
//! #     // The doctest downloads from a one-shot local server instead of the internet.
//! #     use std::io::{BufRead, BufReader, Write};
//! #     let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
//! #     let address = listener.local_addr().unwrap();
//! #     std::thread::spawn(move || {
//! #         let (stream, _) = listener.accept().unwrap();
//! #         let mut reader = BufReader::new(&stream);
//! #         let mut line = String::new();
//! #         while reader.read_line(&mut line).unwrap() > 2 {
//! #             line.clear();
//! #         }
//! #         (&stream)
//! #             .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
//! #             .unwrap();
//! #     });
//! #     wirecatch_engine::Url::parse(&format!("http://{address}/report.pdf")).unwrap()
//! # }
//! use std::sync::Arc;
//!
//! use wirecatch_engine::{CancellationToken, DownloadRequest, Outcome, Progress, Url, download};
//!
//! #[tokio::main]
//! async fn main() -> Result<(), Box<dyn std::error::Error>> {
//!     let url = Url::parse("https://example.com/report.pdf")?;
//! #   let url = local_test_server();
//!     let mut request = DownloadRequest::new(url, std::env::temp_dir().join("downloads"));
//!     request.options.connections = 8;
//!
//!     // Read `progress` from any task or thread to show a progress bar.
//!     let progress = Arc::new(Progress::default());
//!     // `cancel.cancel()` pauses the download; running the same request again resumes it if the server allows it.
//!     let cancel = CancellationToken::new();
//!
//!     match download(request, progress, cancel).await? {
//!         Outcome::Completed { path, bytes, .. } => {
//!             println!("saved {bytes} bytes to {}", path.display());
//! #           std::fs::remove_file(&path)?;
//!         }
//!         Outcome::Paused { path, can_continue, .. } => {
//!             println!("paused {}; can continue: {can_continue}", path.display());
//!         }
//!         // Outcome may gain variants in later versions.
//!         other => println!("{other:?}"),
//!     }
//!     Ok(())
//! }
//! ```
//!
//! [`download`](fn@download) needs a Tokio runtime with the time and I/O drivers enabled
//! (`#[tokio::main]` has both).
//!
//! # What happens during a download
//!
//! 1. The first request asks for `bytes=0-`. A `206` answer proves the server
//!    accepts ranges and gives the size; its body is already the start of the
//!    file, so no separate `HEAD` request is spent.
//! 2. Space for the whole file is reserved without writing it (a sparse file on
//!    NTFS, `fallocate` on Linux), as `<name>.wcpart` ([`PART_EXT`]) next to a
//!    `<name>.wcstate` resume file ([`STATE_EXT`]), both hidden: the hidden
//!    attribute on Windows, a leading dot elsewhere ([`naming::part_paths`]).
//! 3. Up to [`DownloadOptions::connections`] connections each take a range.
//!    When one finishes, it takes over the upper half of the largest range still
//!    left, as long as both halves are at least [`DownloadOptions::min_split`].
//! 4. On success the part file is renamed to its final name and the resume file
//!    is removed. A server without range support falls back to one connection.
//!
//! The file name comes from [`DownloadRequest::file_name`], then the server's
//! `Content-Disposition`, then the URL, and is made safe for Windows and Linux
//! (see [`naming`]). An existing file is never overwritten: a free name such as
//! `report (1).pdf` is used instead. The name is taken by creating its part
//! file, so no other download takes it, and nothing appears under the name
//! itself until the file is complete. The finished file is moved there in a
//! step that refuses to replace anything (see [`naming::move_to_free_name`]),
//! so if another program saved a file under the name meanwhile, that file
//! stays and the download takes the next free name. Set
//! [`DownloadRequest::exact_path`] to own the naming yourself, or
//! [`DownloadRequest::resolve_path`] to pick the path from the server's answer
//! (its suggested name, size and type) once it arrives;
//! [`DownloadRequest::if_exists`] then says whether a file at that path is
//! replaced. [`Progress::path`] tells where the file goes as soon as the server
//! has answered.
//!
//! # Pausing and resuming
//!
//! Cancelling the [`CancellationToken`] stops every connection, writes what has
//! arrived, saves the resume file and returns [`Outcome::Paused`], or the error
//! when the part file could not be flushed to the disk, which also stops a
//! running download by itself. Running the
//! same request again continues from there, as long as the server takes byte
//! ranges and still reports the same size, `ETag` and `Last-Modified`; otherwise,
//! as when the file changed on the server, the download starts over cleanly
//! instead of mixing old and new bytes. A killed
//! process resumes the same way, from the last checkpoint
//! ([`DownloadOptions::checkpoint_interval`]).
//!
//! # Speed limits
//!
//! A [`RateLimiter`] caps the combined speed of every connection that shares it.
//! Give one limiter to every download for a global limit and another to the
//! downloads of one group for a group limit; a download obeys all of its
//! [`DownloadOptions::rate_limiters`]. Limits can change while downloads run.
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use wirecatch_engine::{DownloadRequest, RateLimiter, Url};
//! use wirecatch_engine::units::MIB;
//!
//! let global = Arc::new(RateLimiter::new(Some(10 * MIB))); // 10 MiB/s for everything
//! let queue = Arc::new(RateLimiter::new(None)); // unlimited for now
//!
//! # let url = Url::parse("https://example.com/a.iso").unwrap();
//! let mut request = DownloadRequest::new(url, "downloads");
//! request.options.rate_limiters = vec![global.clone(), queue.clone()];
//!
//! queue.set_limit(Some(2 * MIB)); // takes effect within one chunk
//! ```
//!
//! # Cookies and other request headers
//!
//! [`DownloadOptions::headers`] carries what a browser hands over, such as
//! cookies, `Authorization`, `Referer` and `User-Agent`. Credentials are only
//! ever sent to the origin (scheme, host and port) of [`DownloadRequest::url`].
//! When that URL redirects to another origin, the requests there carry only
//! headers that hold no credentials (`User-Agent`, `Accept`, `Accept-Language`,
//! `Cache-Control`, `DNT`, `Pragma`, and `Referer` cut down to its origin). A
//! `user:password@` in the URL is handled the same way, as an `Authorization`
//! header for its own origin. A redirect from `https` to `http` is refused
//! unless [`DownloadOptions::allow_insecure_redirects`] is set. A redirect
//! target that starts refusing requests (a signed address past its time) sends
//! the download back through the URL it was given, once per refusal; the new
//! target must serve the same file.
//!
//! # Busy servers
//!
//! Network errors, timeouts and `408`, `425`, `429`, `500`, `502`, `503` and
//! `504` answers are retried with growing pauses (see [`Error::is_retryable`] and
//! [`DownloadOptions::retry_backoff`]).
//! A server that accepts a connection but never answers counts as a timeout
//! after [`DownloadOptions::stall_timeout`], and cancelling never waits for it.
//! A `429` or `503` with `Retry-After` is retried no sooner than the server asked,
//! up to five minutes. A server that limits how many connections one client may
//! open is detected: an extra connection it keeps refusing (or asks to wait)
//! hands its work to the connections that are running, and the download
//! finishes with those.
//!
//! Some servers slow down any single request for more than a certain amount,
//! as video sites do to make players fetch a little at a time. Set
//! [`DownloadOptions::max_request_bytes`] for those: no request then asks for
//! more, and each connection fetches its part as a series of requests, one
//! after another on the same connection.
//!
//! All connections share one TLS session cache for the whole process, so only
//! the first connection to a host does a full handshake and later ones, in the
//! same download or the next, resume its session. The trusted root
//! certificates are read once per process. Each connection
//! still has its own TCP connection, so a server that limits speed per
//! connection is really downloaded from in parallel.
//!
//! # FTP and FTPS
//!
//! `ftp://`, `ftps://` and `ftpes://` links download through the same
//! [`download`](fn@download) call, with the same parallel connections, resume files, speed
//! limits and retries:
//!
//! | Link | Encryption | Default port |
//! |---|---|---|
//! | `ftp://` | none | 21 |
//! | `ftps://` | TLS from the start (implicit); on port 21, `AUTH TLS` (explicit) | 990 |
//! | `ftpes://` | `AUTH TLS` on a plain connection (explicit) | 21 |
//!
//! An `ftps` or `ftpes` link never falls back to an unencrypted connection: a
//! server that does not offer TLS, or will not encrypt the data connections,
//! ends the download with [`Error::FtpTlsUnavailable`]. An `ftp` link is not
//! upgraded to TLS behind the caller's back either, so it behaves the same
//! way on every server. Data connections are always passive (`EPSV`, else
//! `PASV`) and go to the address the control connection uses, whatever
//! address the server names.
//!
//! The user name and password come from the URL
//! (`ftp://user:password@host/path`), percent-decoded; without them the
//! engine logs in as `anonymous`. They are only ever sent to that server, are
//! never logged, and are left out of [`RemoteFile::final_url`], errors and the
//! resume file. The path is relative to the folder the server logs in to, as
//! RFC 1738 says; start it with `%2F` for an absolute path. Paths are sent as
//! UTF-8 (`OPTS UTF8 ON` is sent after logging in).
//!
//! FTP goes through a SOCKS5 proxy, its control connection and every data
//! connection alike, and through no other kind: while a proxy that cannot
//! carry FTP covers an FTP link (see [Proxies](#proxies)), the link ends with
//! [`Error::FtpProxyUnsupported`] instead of quietly going around the proxy,
//! unless the proxy's exceptions name its host or
//! [`ManualProxies::ftp_direct`] lets it go directly. Through a proxy that
//! resolves names (`socks5h://`), each connection hands the proxy the server's
//! name again, so for a name with several addresses a data connection may reach
//! another machine than the control connection did, and fail.
//!
//! Each connection logs in once and then downloads range after range: it
//! asks for a passive data connection, sends `REST` with the offset and
//! `RETR`, reads until its range is done and closes the data connection. The
//! size comes from `SIZE`, and `MDTM` (the modification time) plays the part
//! of `Last-Modified` when deciding whether a paused download can continue.
//! A server without `REST` is downloaded over one connection and cannot
//! resume. A server that allows only so many sessions (refusing more with
//! `421`, or with `530` for a login that worked on the first connection) is
//! handled like an HTTP server that limits connections.
//!
//! # Proxies
//!
//! [`DownloadOptions::proxy`] says which proxies a download's requests go
//! through. By default ([`ProxyChoice::System`]) that is what the environment
//! sets, the way most programs read it: `HTTP_PROXY`, `HTTPS_PROXY` and
//! `FTP_PROXY` for their schemes, then `ALL_PROXY`, with `NO_PROXY` naming the
//! hosts reached directly. With no proxy variable set it is the system's proxy
//! setting: on Windows the manual proxy in the network settings; Linux has
//! none the engine reads. An application with a setting of its own passes
//! [`ProxyChoice::Direct`] or [`ProxyChoice::Manual`], and then neither is
//! read.
//!
//! A proxy may be `http://`, `https://`, `socks4://`, `socks5://` or
//! `socks5h://` (the proxy resolves names), with a login in its URL
//! (`http://user:password@proxy.example:8080`). A proxy that refuses the
//! login ends the download with [`Error::ProxyLoginRefused`]. One that refuses
//! the connection itself (nothing listens at its address) ends it at once with
//! that [`Error::Network`], without retrying. HTTP/3 is not used through a
//! proxy, since QUIC would go around it.
//!
//! # HTTP/3 (experimental)
//!
//! With the crate's `http3` feature and [`DownloadOptions::http3`] switched
//! on, a download whose server advertises HTTP/3 (`Alt-Svc: h3`) uses it for
//! its connections, each over a QUIC connection of its own, and falls back to
//! HTTP/2 or HTTP/1.1 quietly when QUIC fails. It is off by default: for
//! bulk downloads several TCP connections are as fast, and QUIC costs more
//! processor time per byte.

mod abandon;
mod checkpoint;
mod download;
mod error;
mod fetch;
mod file_work;
mod ftp;
mod host_pace;
mod http;
#[cfg(feature = "http3")]
mod http3;
mod limiter;
pub mod naming;
mod net_guard;
pub mod numeric;
mod options;
mod progress;
mod proxy;
mod receive;
mod request;
mod retry;
mod segment;
mod socks;
mod state;
mod storage;
mod target;
pub mod task;
mod transport;
pub mod units;
pub mod url;
mod worker;
mod writer;

/// HTTP header names and values, for [`DownloadOptions::headers`].
pub use ::http::header;
pub use ::url::Url;
pub use download::{
    DownloadRequest, ExistingFile, Outcome, PathRejected, PathResolver, RemoteFile, download,
};
pub use error::HELD_FILE_CODES;
pub use error::{Error, IoAction, NetworkError, NetworkFailure, REFUSED_LINK_STATUSES, Result};
pub use fetch::{Fetched, Fetcher, SegmentSource};
pub use file_work::FileWork;
pub use host_pace::{HostPace, HostProgress, HostWait};
pub use limiter::RateLimiter;
pub use net_guard::{AddressKind, PrivateNetwork};
pub use options::{DownloadOptions, HttpCookies, MAX_BUFFER_SIZE, MAX_CONNECTIONS};
pub use progress::{Progress, Retry};
pub use proxy::{ManualProxies, ProxyChoice, ProxyRoute, ProxySetting};
pub use retry::Backoff;
pub use state::resume_file_url;
pub use storage::{PART_EXT, STATE_EXT};
pub use tokio_util::sync::CancellationToken;
