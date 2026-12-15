//! Turns engine errors into messages for a person, each with the fix to offer (D3, rule 4).

use std::io;
use std::path::Path;
use wirecatch_product::PRODUCT_NAME;

use wirecatch_engine::{
    Error as EngineError, HELD_FILE_CODES, IoAction, NetworkFailure, ProxySetting,
};
use wirecatch_protocol::app::{FixAction, UserError};
use wirecatch_sites::local_network::ChosenBy;

/// Raw OS codes for a full disk, in case the standard library does not classify them.
#[cfg(windows)]
const DISK_FULL_CODES: &[i32] = &[39, 112]; // ERROR_HANDLE_DISK_FULL, ERROR_DISK_FULL
#[cfg(unix)]
const DISK_FULL_CODES: &[i32] = &[28, 122]; // ENOSPC, EDQUOT
#[cfg(not(any(windows, unix)))]
const DISK_FULL_CODES: &[i32] = &[];

/// Whether the link delivered data before it failed, which turns a refusal into an expired link, and what the next run does with that data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Worked {
    /// The next run continues from the data kept.
    Before,
    /// Nothing kept can be continued, so the next run starts from the beginning.
    BeforeStartsOver,
    Never,
}

impl Worked {
    /// `what` happened, with what trying again does with the data so far.
    fn retry(self, what: &str) -> UserError {
        let next = match self {
            Worked::Before => "Try again; the part already downloaded is kept.",
            Worked::BeforeStartsOver => "Try again; the download starts from the beginning.",
            Worked::Never => "Try again.",
        };
        fix(format!("{what} {next}"), FixAction::Retry)
    }
}

/// The engine retried before giving up, so a dropped connection is one that kept dropping.
fn network_problem(failure: NetworkFailure, worked: Worked) -> UserError {
    match failure {
        NetworkFailure::TimedOut => fix(
            "The server took too long to answer. Try again in a few minutes.",
            FixAction::Retry,
        ),
        NetworkFailure::Unreachable => fix(
            "Could not reach the server. Check your internet connection, then try again.",
            FixAction::Retry,
        ),
        NetworkFailure::Dropped => worked.retry("The connection to the server kept dropping."),
        NetworkFailure::Unreadable => fix(
            "The server sent a reply that could not be read. Try again in a few minutes; if it keeps happening, the problem is on the site's side.",
            FixAction::Retry,
        ),
        // `Other`, and a kind added to the engine after this was written.
        _ => fix(
            "The connection to the server failed. Check your internet connection, then try again.",
            FixAction::Retry,
        ),
    }
}

fn certificate_refused() -> UserError {
    fix(
        format!(
            "This site's security certificate could not be verified, so {PRODUCT_NAME} did not download from it. Check that your computer's date and time are right. If they are, the site needs to fix its certificate."
        ),
        FixAction::Retry,
    )
}

/// No fix: retrying would hit the same insecure redirect.
fn insecure_redirect() -> UserError {
    UserError {
        message: format!(
            "The site tried to switch this secure download to an unencrypted connection, where it could be read or changed on the way, so {PRODUCT_NAME} stopped it. Get the file from another link or ask the site to fix it."
        ),
        fix: None,
    }
}

/// Describes why a download failed, saved in `folder`.
#[must_use]
pub fn describe(error: &EngineError, folder: &Path, worked: Worked) -> UserError {
    match error.cause() {
        EngineError::HttpStatus { status, .. } => http_status(*status, worked),
        EngineError::InvalidUrl(_) => fix(
            "This link is not a valid web address. Refresh the link with one copied from the page.",
            FixAction::RefreshLink,
        ),
        EngineError::Network(e) => network_problem(e.failure(), worked),
        EngineError::Certificate { .. } => certificate_refused(),
        EngineError::TooManyRedirects { .. } => fix(
            format!(
                "This link keeps sending {PRODUCT_NAME} somewhere else and never reaches the file. Open it in your browser to check it, or refresh the link with a fresh one."
            ),
            FixAction::RefreshLink,
        ),
        EngineError::RedirectWithoutLocation { .. } => fix(
            "The server sent a broken redirect for this link. Refresh the link with one copied from the page.",
            FixAction::RefreshLink,
        ),
        EngineError::InsecureRedirect { .. } => insecure_redirect(),
        // Only the manager's own resolver refuses a file, and the reason that
        // reaches a person is that the server sent something other than the file
        // the browser saw: a fresh link from the page is the way out.
        EngineError::TargetRejected(reason) => fix(reason.message(), FixAction::RefreshLink),
        // Who chose the link decides the words and the fix: a download's run
        // uses `private_network`; this is for requests no one link stands for.
        EngineError::PrivateNetwork { .. } => UserError {
            message: format!(
                "{PRODUCT_NAME} did not follow this address to a device on your own network, which it blocks for safety."
            ),
            fix: None,
        },
        EngineError::Internal(detail) => fix(
            format!(
                "Something went wrong inside {PRODUCT_NAME} ({detail}). Try again, and please report it if it keeps happening."
            ),
            FixAction::Retry,
        ),
        EngineError::Stalled { after } => worked.retry(&format!(
            "The server stopped sending data for {}.",
            how_long(*after)
        )),
        EngineError::PrematureEof { .. } => {
            worked.retry("The connection closed before the file was finished.")
        }
        EngineError::RangeNotHonored { .. } => fix(
            "The server stopped allowing downloads to continue where they left off. Try again to restart the download.",
            FixAction::Retry,
        ),
        EngineError::RemoteChanged => fix(
            "The file changed on the server while it was downloading. Try again to download the new version.",
            FixAction::Retry,
        ),
        EngineError::Io {
            action,
            path,
            source,
        } => io_failure(*action, path, source, folder),
        EngineError::Cancelled => fix(
            "The download stopped before it began. Try again.",
            FixAction::Retry,
        ),
        EngineError::FtpReply { code, message, .. } => ftp_reply(*code, message),
        EngineError::FtpLoginRefused {
            host,
            code,
            message,
            anonymous,
            ..
        } => ftp_login_refused(host, *code, message, *anonymous),
        EngineError::FtpTlsUnavailable { host, .. } => ftp_tls_unavailable(host),
        EngineError::FtpProxyUnsupported { setting, .. } => ftp_proxy_unsupported(setting),
        EngineError::ProxyLoginRefused => proxy_login_refused(),
        EngineError::InvalidOption(option) => invalid_option(option),
        EngineError::TooLarge { .. } => too_large(),
        // A kind of error added to the engine after this was written.
        other => fix(
            format!("The download failed ({other}). Try again."),
            FixAction::Retry,
        ),
    }
}

/// The same answer would come again, so only another link can help.
fn too_large() -> UserError {
    fix(
        format!(
            "The server sent far more than expected for this address, so {PRODUCT_NAME} stopped reading it. Refresh the link with one copied from the page."
        ),
        FixAction::RefreshLink,
    )
}

/// What `action` on `path` failing with `source` comes to, while saving into `folder`.
fn io_failure(action: IoAction, path: &Path, source: &io::Error, folder: &Path) -> UserError {
    // A partial file is hidden, so the person is shown the file it becomes.
    let shown = wirecatch_engine::naming::finished_path_of(path);
    let what = format!("{action} ({})", shown.display());
    // Windows only: a held file refuses other programs there. On Unix nothing holds a file, and a refused rename means the folder cannot be written.
    let existing = (cfg!(windows)
        && matches!(
            action,
            IoAction::OpenFile
                | IoAction::Write
                | IoAction::Resize
                | IoAction::Flush
                | IoAction::ReadResume
                | IoAction::DeleteResume
                | IoAction::Finish
        ))
    .then_some(Existing {
        shown: &shown,
        opened: matches!(action, IoAction::Write | IoAction::Resize | IoAction::Flush),
    });
    disk_failure(source, folder, &what, existing)
}

/// The file already there that a failed operation was done to.
struct Existing<'a> {
    shown: &'a Path,
    /// This run already holds it open for writing, so a refusal now is not another program's hold, which would have refused the open.
    opened: bool,
}

/// A download's saved link that no longer parses.
#[must_use]
pub fn invalid_link() -> UserError {
    describe(
        &EngineError::InvalidUrl(String::new()),
        Path::new(""),
        Worked::Never,
    )
}

/// Why a file the app fetches for itself (an add-on, an update) failed. No row shows it, so nothing here points at a link to refresh, a folder to choose or a queue to change.
#[must_use]
pub fn describe_app_file(error: &EngineError, folder: &Path) -> String {
    const CANNOT_SEND: &str = "Try again later, and please report it if it keeps happening.";
    match error {
        EngineError::HttpStatus { status, .. } if !matches!(status, 408 | 425 | 429 | 500..=599) => {
            format!("The server refused to send this file (error {status}). {CANNOT_SEND}")
        }
        EngineError::InvalidUrl(_)
        | EngineError::TooManyRedirects { .. }
        | EngineError::RedirectWithoutLocation { .. }
        | EngineError::InsecureRedirect { .. }
        | EngineError::TooLarge { .. } => {
            format!("The server did not send this file properly. {CANNOT_SEND}")
        }
        EngineError::TargetRejected(reason) => reason.message().to_owned(),
        EngineError::ProxyLoginRefused => "The proxy asked for a user name and password, or did not accept the ones it was given. Check them in Settings > Network.".to_owned(),
        other => {
            let told = describe(other, folder, Worked::Never);
            if told.fix == Some(FixAction::ChooseFolder) {
                format!(
                    "{PRODUCT_NAME} cannot save files in {}. Check that you may write there and that its drive is connected, then try again.",
                    folder.display()
                )
            } else {
                told.message
            }
        }
    }
}

/// Why a link was refused for leading to a device on the person's own network,
/// in the words for whoever chose it (D34.5, D39).
#[must_use]
pub fn private_network(chosen_by: ChosenBy) -> UserError {
    match chosen_by {
        // Pasting the same link in the main window makes it the person's own, which
        // may reach their network: the one way out, and it does not loop. A link
        // given in a download's own window keeps the website's rule (D43.5).
        ChosenBy::Website => UserError {
            message: format!(
                "This link leads to a device on your own network, and {PRODUCT_NAME} does not follow a link a website gave it there. If you trust this link, give the download a new link in {PRODUCT_NAME}'s main window and paste the same one: a link you paste there yourself may reach your own network."
            ),
            fix: Some(FixAction::RefreshLink),
        },
        // The link itself was allowed; somewhere on the internet it was sent
        // on into the local network, which pasting it again would not change.
        ChosenBy::Person | ChosenBy::LocalPage => UserError {
            message: format!(
                "This link sent {PRODUCT_NAME} on from the internet to a device on your own network, which {PRODUCT_NAME} does not follow. Use the device's own address on your network instead."
            ),
            fix: None,
        },
    }
}

/// [`describe`] for a download's own run, whose link `chosen_by` chose and which went through
/// the proxy `through_proxy` names, if one.
#[must_use]
pub fn describe_run(
    error: &EngineError,
    folder: &Path,
    worked: Worked,
    chosen_by: ChosenBy,
    through_proxy: Option<&str>,
) -> UserError {
    match (error.cause(), through_proxy) {
        (EngineError::PrivateNetwork { .. }, _) => private_network(chosen_by),
        // Through a proxy, the first connection is the proxy's (D73.4).
        (EngineError::Network(e), Some(proxy)) if e.is_connect() => fix(
            format!(
                "Could not reach the proxy {proxy}. Move the download to a queue with another proxy, or check the proxy in Settings > Network."
            ),
            FixAction::ChangeQueue,
        ),
        // The proxy's own certificate, or one it put in the site's place.
        (EngineError::Certificate { .. }, Some(proxy)) => fix(
            format!(
                "A security certificate on this connection could not be verified, and the proxy {proxy} may be the cause. Move the download to a queue with another proxy, or check the proxy in Settings > Network."
            ),
            FixAction::ChangeQueue,
        ),
        (other, _) => describe(other, folder, worked),
    }
}

/// Why a capture from a private window that has since closed stays in the browser.
#[must_use]
pub fn private_session_ended() -> String {
    "The private window it came from has closed.".to_owned()
}

/// Why a website's link to the local network is not taken over, for the
/// browser's notice: there is no download in the app to act on.
#[must_use]
pub fn capture_to_own_network() -> String {
    format!(
        "It leads to a device on your own network, which {PRODUCT_NAME} does not reach for a link a website gave."
    )
}

/// The message shown when saving to the download list keeps failing.
#[must_use]
pub fn storage_failed(reason: &str) -> UserError {
    fix(
        format!(
            "{PRODUCT_NAME} could not save changes to the download list ({reason}). Recent changes may be lost when it closes. Make sure the disk has free space."
        ),
        FixAction::FreeDiskSpace,
    )
}

/// The message for a download whose run ended without a result (a bug).
#[must_use]
pub fn stopped_unexpectedly(worked: Worked) -> UserError {
    worked.retry("The download stopped unexpectedly.")
}

/// An old saved Replace answer could have been withdrawn before the app closed.
#[must_use]
pub fn unconfirmed_replace() -> UserError {
    fix(
        "The saved Replace choice could not be confirmed. Try again to save a separate copy without changing any existing file or saved progress.",
        FixAction::Retry,
    )
}

/// An `ftps` or `ftpes` link to a server that offers no encryption.
fn ftp_tls_unavailable(host: &str) -> UserError {
    fix(
        format!(
            "The FTP server {host} does not offer encryption, so {PRODUCT_NAME} stopped rather than download without it. If an unencrypted download is acceptable, refresh the link with one that starts with ftp:// instead."
        ),
        FixAction::RefreshLink,
    )
}

/// A proxy that wants a login it was not given, or refused the one it was.
fn proxy_login_refused() -> UserError {
    fix(
        "The proxy asked for a user name and password, or did not accept the ones it was given. Move the download to a queue with another proxy, or check the proxy's user name and password in Settings > Network.",
        FixAction::ChangeQueue,
    )
}

/// An FTP link while `setting` asks for a proxy that cannot carry it.
fn ftp_proxy_unsupported(setting: &ProxySetting) -> UserError {
    match setting {
        ProxySetting::Variable(name) => fix(
            format!(
                "FTP downloads can only go through a SOCKS5 proxy, and the {name} setting on this computer asks for another kind. Remove {name} from the environment to download this link directly, or choose a proxy in the proxy settings, then try again."
            ),
            FixAction::ProxySettings,
        ),
        ProxySetting::System => fix(
            "FTP downloads can only go through a SOCKS5 proxy, and the proxy in this computer's network settings, which covers this link, is another kind. Turn that proxy off or add this server to its exceptions, or choose a proxy in the proxy settings, then try again.",
            FixAction::ProxySettings,
        ),
        ProxySetting::Given => fix(
            "FTP downloads can only go through a SOCKS5 proxy, and the proxy in the proxy settings is another kind. Turn on “FTP links skip the proxy” in Settings > Network, add this server to the hosts that skip the proxy, or use a SOCKS5 proxy, then try again.",
            FixAction::ProxySettings,
        ),
        // A kind of setting added to the engine after this was written.
        _ => fix(
            "FTP downloads can only go through a SOCKS5 proxy, and a proxy set on this computer covers this link. Turn it off to download this link directly, then try again.",
            FixAction::ProxySettings,
        ),
    }
}

/// A download option out of range. Settings are checked when they change and
/// brought into range when they load, so this is a fault in Wirecatch: trying
/// again cannot help, and no fix is offered.
fn invalid_option(option: &str) -> UserError {
    UserError {
        message: format!(
            "{PRODUCT_NAME} could not start this download because a setting it uses ({option}) is out of range. Check Settings, then add the download again."
        ),
        fix: None,
    }
}

/// An FTP server that refused the login: an anonymous one needs a name and
/// password in the link, a named one the right ones.
fn ftp_login_refused(host: &str, code: u16, message: &str, anonymous: bool) -> UserError {
    let answer = message.trim().trim_end_matches('.');
    let message = if anonymous {
        format!(
            "The FTP server {host} does not allow anonymous downloads (it answered \"{code} {answer}\"). Refresh the link with one that includes your user name and password, like ftp://name:password@{host}/file."
        )
    } else {
        format!(
            "The FTP server {host} did not accept the user name or password in the link (it answered \"{code} {answer}\"). Refresh the link with the right ones."
        )
    };
    fix(message, FixAction::RefreshLink)
}

/// An FTP server's error reply: 550 and friends mean the file is not there or not
/// readable, 4xx a temporary problem.
fn ftp_reply(code: u16, message: &str) -> UserError {
    let said = message.trim().trim_end_matches('.');
    let lower = said.to_ascii_lowercase();
    match code {
        550 if lower.contains("permission") || lower.contains("denied") => fix(
            format!(
                "The FTP server does not allow reading this file (\"{code} {said}\"). Refresh the link with one that includes a user name and password that may read it."
            ),
            FixAction::RefreshLink,
        ),
        550 => fix(
            format!(
                "The FTP server says this file does not exist (\"{code} {said}\"). Check the link, or refresh it with one copied from the page."
            ),
            FixAction::RefreshLink,
        ),
        400..=499 => fix(
            format!(
                "The FTP server is busy or had a temporary problem (\"{code} {said}\"). Try again in a few minutes."
            ),
            FixAction::Retry,
        ),
        _ => fix(
            format!("The FTP server refused the download (\"{code} {said}\"). Try again."),
            FixAction::Retry,
        ),
    }
}

fn http_status(status: u16, worked: Worked) -> UserError {
    match status {
        401 | 403 | 404 | 410 if worked == Worked::Before => fix(
            format!(
                "The download link has expired (the server answered {status}). Open the page again and refresh the link; the part already downloaded is kept."
            ),
            FixAction::RefreshLink,
        ),
        401 | 403 | 404 | 410 if worked == Worked::BeforeStartsOver => fix(
            format!(
                "The download link has expired (the server answered {status}). Open the page again and refresh the link; the download then starts from the beginning."
            ),
            FixAction::RefreshLink,
        ),
        401 | 403 => fix(
            format!(
                "The server refused access to this file (error {status}). You may need to sign in on the page first. Then refresh the link."
            ),
            FixAction::RefreshLink,
        ),
        404 | 410 => fix(
            format!(
                "The server says this file does not exist (error {status}). Check the link, or refresh it with one copied from the page."
            ),
            FixAction::RefreshLink,
        ),
        408 | 425 | 429 | 500..=599 => fix(
            format!(
                "The server is busy or having trouble (error {status}). Try again in a few minutes."
            ),
            FixAction::Retry,
        ),
        _ => fix(
            format!("The server rejected the download (error {status}). Try again."),
            FixAction::Retry,
        ),
    }
}

/// A span of time in words: `less than a second`, `1 second`, `30 seconds`.
fn how_long(span: std::time::Duration) -> String {
    match span.as_secs() {
        0 => "less than a second".to_owned(),
        1 => "1 second".to_owned(),
        seconds => format!("{seconds} seconds"),
    }
}

/// Describes a file operation that failed while saving into `folder`.
#[must_use]
pub fn disk(error: &io::Error, folder: &Path) -> UserError {
    disk_failure(
        error,
        folder,
        &format!("write the file to {}", folder.display()),
        None,
    )
}

/// Describes a file operation that failed while saving into `folder`; `what`
/// says what could not be done, as in `create the folder (/x)`, and `existing` is
/// the file already there that it was done to, if any: being refused one says nothing about the folder.
fn disk_failure(
    error: &io::Error,
    folder: &Path,
    what: &str,
    existing: Option<Existing<'_>>,
) -> UserError {
    let folder = folder.display();
    let disk_full = matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded
    ) || error
        .raw_os_error()
        .is_some_and(|code| DISK_FULL_CODES.contains(&code));
    if disk_full {
        return fix(
            format!(
                "The disk is full. Free up space on the drive that holds {folder}, then try again."
            ),
            FixAction::FreeDiskSpace,
        );
    }
    let held = error
        .raw_os_error()
        .is_some_and(|code| HELD_FILE_CODES.contains(&code));
    let refused = error.kind() == io::ErrorKind::PermissionDenied;
    if let Some(file) = existing {
        let name = file.shown.display();
        if held {
            return fix(
                format!(
                    "{PRODUCT_NAME} could not use {name} because another program has it open. Close that program, then try again."
                ),
                FixAction::Retry,
            );
        }
        if refused && file.opened {
            return fix(
                format!(
                    "Windows stopped {PRODUCT_NAME} from writing to {name}. Security software may be blocking {PRODUCT_NAME}: allow it in your antivirus, or in Controlled folder access in Windows Security, then try again."
                ),
                FixAction::Retry,
            );
        }
        if refused {
            return fix(
                format!(
                    "{PRODUCT_NAME} could not use {name}. Another program may have it open, it may be read-only, or security software may be blocking {PRODUCT_NAME}. Close that program or allow {PRODUCT_NAME} in your security software, then try again."
                ),
                FixAction::Retry,
            );
        }
    }
    match error.kind() {
        // Controlled folder access refuses new files in the folders it protects.
        io::ErrorKind::PermissionDenied if cfg!(windows) => fix(
            format!(
                "{PRODUCT_NAME} is not allowed to save files in {folder}. Choose another folder, or allow {PRODUCT_NAME} in your security software if it blocks {PRODUCT_NAME} there, such as Controlled folder access in Windows Security."
            ),
            FixAction::ChooseFolder,
        ),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => fix(
            format!(
                "{PRODUCT_NAME} is not allowed to save files in {folder}. Choose another folder."
            ),
            FixAction::ChooseFolder,
        ),
        // A file standing where a folder must be created shows up as AlreadyExists.
        io::ErrorKind::NotFound
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::AlreadyExists
        | io::ErrorKind::InvalidFilename => fix(
            format!("The folder {folder} cannot be used. Choose another folder."),
            FixAction::ChooseFolder,
        ),
        _ => fix(
            format!("Could not {what}: {error}. Check the drive, then try again."),
            FixAction::Retry,
        ),
    }
}

fn fix(message: impl Into<String>, action: FixAction) -> UserError {
    UserError {
        message: message.into(),
        fix: Some(action),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_saved_link_that_no_longer_parses_asks_for_a_new_one() {
        let given = invalid_link();
        assert_eq!(given.fix, Some(FixAction::RefreshLink));
        assert!(given.message.contains("not a valid web address"));
    }

    #[test]
    fn a_file_the_app_fetches_for_itself_is_told_nothing_about_links_folders_or_queues() {
        let errors = [
            status(401),
            status(403),
            status(404),
            status(410),
            status(400),
            EngineError::InvalidUrl("x".into()),
            EngineError::TooManyRedirects { url: "u".into() },
            EngineError::RedirectWithoutLocation {
                status: 302,
                url: "u".into(),
            },
            insecure(),
            EngineError::TooLarge {
                url: "u".into(),
                limit: 1,
            },
            EngineError::ProxyLoginRefused,
            EngineError::Io {
                action: wirecatch_engine::IoAction::CreateFile,
                path: "/d/f".into(),
                source: io::ErrorKind::PermissionDenied.into(),
            },
            EngineError::Io {
                action: wirecatch_engine::IoAction::CreateFolder,
                path: "/d".into(),
                source: io::ErrorKind::NotADirectory.into(),
            },
        ];
        for error in &errors {
            let told = describe_app_file(error, Path::new("/d")).to_lowercase();
            for advice in ["link", "another folder", "queue"] {
                assert!(!told.contains(advice), "{advice} in {told}");
            }
            assert!(told.ends_with('.'), "{told}");
        }
        let full = describe_app_file(&io(io::ErrorKind::StorageFull.into()), Path::new("/d"));
        assert!(full.contains("disk is full"), "{full}");
        let rejected = EngineError::TargetRejected(wirecatch_engine::PathRejected::new(
            "The installer is wrong.",
        ));
        assert_eq!(
            describe_app_file(&rejected, Path::new("/d")),
            "The installer is wrong."
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_refused_rename_on_unix_asks_for_another_folder() {
        let error = EngineError::Io {
            action: wirecatch_engine::IoAction::Finish,
            path: "/d/f.bin".into(),
            source: io::ErrorKind::PermissionDenied.into(),
        };
        let told = describe(&error, Path::new("/d"), Worked::Before);
        assert_eq!(told.fix, Some(FixAction::ChooseFolder), "{}", told.message);
    }

    #[cfg(windows)]
    #[test]
    fn a_file_held_by_another_program_is_not_blamed_on_the_folder() {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        for (action, source) in [
            (
                wirecatch_engine::IoAction::Finish,
                io::Error::from(io::ErrorKind::PermissionDenied),
            ),
            (
                wirecatch_engine::IoAction::OpenFile,
                io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION),
            ),
        ] {
            let error = EngineError::Io {
                action,
                path: "/d/f.bin".into(),
                source,
            };
            let told = describe(&error, Path::new("/d"), Worked::Before);
            assert_eq!(told.fix, Some(FixAction::Retry), "{}", told.message);
            assert!(told.message.contains("/d/f.bin"), "{}", told.message);
            assert!(
                told.message.to_lowercase().contains("another program"),
                "{}",
                told.message
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_write_refused_after_the_file_opened_points_at_security_software() {
        for action in [
            wirecatch_engine::IoAction::Write,
            wirecatch_engine::IoAction::Resize,
            wirecatch_engine::IoAction::Flush,
        ] {
            let error = EngineError::Io {
                action,
                path: r"C:\d\f.zip.wcpart".into(),
                source: io::Error::from(io::ErrorKind::PermissionDenied),
            };
            let told = describe(&error, Path::new(r"C:\d"), Worked::Before);
            assert_eq!(told.fix, Some(FixAction::Retry), "{}", told.message);
            assert!(told.message.contains(r"C:\d\f.zip"), "{}", told.message);
            assert!(!told.message.contains(".wcpart"), "{}", told.message);
            assert!(
                told.message.contains("Controlled folder access"),
                "{}",
                told.message
            );
            assert!(
                !told.message.contains("another program"),
                "{}",
                told.message
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn replacing_a_file_another_program_holds_is_not_blamed_on_the_folder() {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;

        let dir = wirecatch_test_support::private_dir("messages-held").unwrap();
        let (part, target) = (dir.join("f.bin.wcpart"), dir.join("f.bin"));
        std::fs::write(&part, b"new").unwrap();
        std::fs::write(&target, b"old").unwrap();
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&target)
            .unwrap();
        let source = std::fs::rename(&part, &target).unwrap_err();
        let sharing = match source.raw_os_error() {
            Some(32 | 33) => true,
            Some(5) => false,
            other => panic!("expected a held destination or denied replacement, got {other:?}"),
        };
        let error = EngineError::Io {
            action: wirecatch_engine::IoAction::Finish,
            path: target.clone(),
            source,
        };
        let told = describe(&error, &dir, Worked::Before);
        assert_eq!(told.fix, Some(FixAction::Retry), "{}", told.message);
        assert!(
            told.message.contains(&*target.to_string_lossy()),
            "{}",
            told.message
        );
        let explanation = if sharing {
            "another program has it open"
        } else {
            "Another program may have it open"
        };
        assert!(told.message.contains(explanation), "{}", told.message);
        drop(held);
        std::fs::rename(&part, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
    }

    #[test]
    fn an_answer_over_its_limit_is_not_offered_a_retry() {
        let error = EngineError::TooLarge {
            url: "u".into(),
            limit: 1,
        };
        let told = describe(&error, Path::new("/d"), Worked::Never);
        assert_eq!(told.fix, Some(FixAction::RefreshLink));
        assert!(!told.message.contains("Try again"), "{}", told.message);
    }

    fn status(code: u16) -> EngineError {
        EngineError::HttpStatus {
            status: code,
            url: "https://example.com/f".into(),
        }
    }

    fn action(error: &EngineError, worked: Worked) -> Option<FixAction> {
        describe(error, Path::new("/downloads"), worked).fix
    }

    // It fell into the catch-all and told the person to try again, which can never help.
    #[test]
    fn an_option_out_of_range_is_not_offered_a_retry() {
        let error = EngineError::InvalidOption("connections");
        let described = describe(&error, Path::new("/downloads"), Worked::Never);
        assert_eq!(described.fix, None);
        assert!(
            !described.message.contains("Try again"),
            "{}",
            described.message
        );
        assert!(
            described.message.contains("connections"),
            "{}",
            described.message
        );
    }

    #[test]
    fn ftp_replies_say_what_happened_and_offer_a_fix() {
        let missing = ftp_reply(550, "No such file or directory.");
        assert_eq!(missing.fix, Some(FixAction::RefreshLink));
        assert!(
            missing.message.contains("does not exist"),
            "{}",
            missing.message
        );
        assert!(
            missing
                .message
                .contains("\"550 No such file or directory\"")
        );
        let denied = ftp_reply(550, "Permission denied");
        assert_eq!(denied.fix, Some(FixAction::RefreshLink));
        assert!(denied.message.contains("does not allow reading"));
        let busy = ftp_reply(421, "Too many connections");
        assert_eq!(busy.fix, Some(FixAction::Retry));
        assert!(busy.message.contains("busy"));
        let other = ftp_reply(502, "Command not implemented");
        assert_eq!(other.fix, Some(FixAction::Retry));
        for e in [missing, denied, busy, other] {
            assert!(e.message.ends_with('.') && !e.message.contains('\u{2014}'));
        }
    }

    #[test]
    fn an_ftp_link_behind_a_proxy_says_which_setting_to_change() {
        let variable = ftp_proxy_unsupported(&ProxySetting::Variable("ALL_PROXY".into()));
        assert!(
            variable
                .message
                .contains("Remove ALL_PROXY from the environment")
        );
        let system = ftp_proxy_unsupported(&ProxySetting::System);
        assert!(system.message.contains("network settings"));
        assert!(system.message.contains("exceptions"));
        let given = ftp_proxy_unsupported(&ProxySetting::Given);
        assert!(given.message.contains("FTP links skip the proxy"));
        // A proxy that refuses the login is another queue's to avoid (D73.4).
        let login = describe(
            &EngineError::ProxyLoginRefused,
            Path::new(""),
            Worked::Never,
        );
        assert!(login.message.contains("user name and password"));
        assert_eq!(login.fix, Some(FixAction::ChangeQueue));
        for e in [variable, system, given] {
            assert_eq!(e.fix, Some(FixAction::ProxySettings));
            assert!(e.message.ends_with('.') && !e.message.contains('\u{2014}'));
        }
    }

    #[test]
    fn refused_link_that_worked_before_is_expired() {
        for code in [403, 404, 410] {
            let e = describe(&status(code), Path::new("/d"), Worked::Before);
            assert_eq!(e.fix, Some(FixAction::RefreshLink));
            assert!(e.message.contains("expired"), "{}", e.message);
        }
        assert!(
            !describe(&status(404), Path::new("/d"), Worked::Never)
                .message
                .contains("expired")
        );
        let starts_over = describe(&status(403), Path::new("/d"), Worked::BeforeStartsOver);
        assert!(starts_over.message.contains("expired"));
        assert_eq!(starts_over.fix, Some(FixAction::RefreshLink));
    }

    #[test]
    fn only_a_download_that_will_continue_is_promised_its_part() {
        const KEPT: &str = "already downloaded is kept";
        let eof = EngineError::PrematureEof { at: 1, end: 2 };
        let said = |error: &EngineError, worked| describe(error, Path::new("/d"), worked).message;
        for error in [status(403), status(404), stalled(), eof] {
            let continues = said(&error, Worked::Before);
            assert!(continues.contains(KEPT), "{continues}");
            let starts_over = said(&error, Worked::BeforeStartsOver);
            assert!(!starts_over.contains(KEPT), "{starts_over}");
            assert!(
                starts_over.contains("starts from the beginning"),
                "{starts_over}"
            );
            let never = said(&error, Worked::Never);
            assert!(!never.contains(KEPT), "{never}");
            assert!(!never.contains("beginning"), "{never}");
        }
        let vanished = |worked| stopped_unexpectedly(worked).message;
        assert!(vanished(Worked::Before).contains(KEPT));
        assert!(!vanished(Worked::BeforeStartsOver).contains(KEPT));
        assert!(!vanished(Worked::Never).contains(KEPT));
    }

    #[test]
    fn a_rejected_download_suggests_retry_without_a_link_refresh() {
        for (error, code) in [
            (http_status(400, Worked::Never), "400"),
            (ftp_reply(502, "Command not implemented"), "502"),
        ] {
            assert_eq!(error.fix, Some(FixAction::Retry));
            assert!(error.message.contains(code), "{}", error.message);
            assert!(error.message.contains("Try again"), "{}", error.message);
            assert!(!error.message.contains("refresh"), "{}", error.message);
        }
    }

    #[test]
    fn server_trouble_and_network_problems_offer_retry() {
        assert_eq!(action(&status(503), Worked::Never), Some(FixAction::Retry));
        assert_eq!(action(&status(429), Worked::Before), Some(FixAction::Retry));
        assert_eq!(action(&stalled(), Worked::Before), Some(FixAction::Retry));
        assert_eq!(
            action(&EngineError::RemoteChanged, Worked::Before),
            Some(FixAction::Retry)
        );
        assert_eq!(
            action(&EngineError::PrematureEof { at: 1, end: 2 }, Worked::Before),
            Some(FixAction::Retry)
        );
    }

    #[test]
    fn a_connection_that_broke_after_it_opened_is_not_called_unreachable() {
        const UNREACHABLE: &str = "Could not reach the server";
        let dropped = network_problem(NetworkFailure::Dropped, Worked::Before);
        assert!(
            dropped.message.contains("kept dropping"),
            "{}",
            dropped.message
        );
        assert!(dropped.message.contains("already downloaded is kept"));
        let unreadable = network_problem(NetworkFailure::Unreadable, Worked::Never);
        assert!(
            unreadable.message.contains("reply that could not be read"),
            "{}",
            unreadable.message
        );
        let other = network_problem(NetworkFailure::Other, Worked::Never);
        for told in [&dropped, &unreadable, &other] {
            assert!(!told.message.contains(UNREACHABLE), "{}", told.message);
            assert_eq!(told.fix, Some(FixAction::Retry));
        }
        let unreachable = network_problem(NetworkFailure::Unreachable, Worked::Never);
        assert!(unreachable.message.starts_with(UNREACHABLE));
        for failure in [
            NetworkFailure::TimedOut,
            NetworkFailure::Unreachable,
            NetworkFailure::Dropped,
            NetworkFailure::Unreadable,
            NetworkFailure::Other,
        ] {
            let m = network_problem(failure, Worked::BeforeStartsOver).message;
            assert!(!m.contains('\u{2014}') && m.ends_with('.'), "{m}");
        }
    }

    /// A stall as the engine reports it.
    fn stalled() -> EngineError {
        EngineError::Stalled {
            after: std::time::Duration::from_secs(30),
        }
    }

    /// A disk error as the engine reports it.
    fn io(source: io::Error) -> EngineError {
        EngineError::Io {
            action: wirecatch_engine::IoAction::Write,
            path: "/downloads/f.bin.wcpart".into(),
            source,
        }
    }

    #[test]
    fn full_disk_asks_for_space() {
        for kind in [io::ErrorKind::StorageFull, io::ErrorKind::QuotaExceeded] {
            assert_eq!(
                action(&io(kind.into()), Worked::Before),
                Some(FixAction::FreeDiskSpace)
            );
        }
        #[cfg(windows)]
        let raw_codes = [39, 112];
        #[cfg(unix)]
        let raw_codes = [28, 122];
        #[cfg(not(any(windows, unix)))]
        let raw_codes = [];
        for code in raw_codes {
            let error = io(io::Error::from_raw_os_error(code));
            assert_eq!(
                action(&error, Worked::Before),
                Some(FixAction::FreeDiskSpace),
                "{code}"
            );
        }
    }

    #[test]
    fn a_stall_says_how_long_in_words() {
        let said = |after| {
            describe(
                &EngineError::Stalled { after },
                Path::new("/d"),
                Worked::Before,
            )
            .message
        };
        let short = said(std::time::Duration::from_millis(500));
        assert!(short.contains("for less than a second"), "{short}");
        let one = said(std::time::Duration::from_secs(1));
        assert!(
            one.contains("for 1 second.") || one.contains("for 1 second "),
            "{one}"
        );
        let many = said(std::time::Duration::from_secs(30));
        assert!(many.contains("for 30 seconds"), "{many}");
    }

    #[test]
    fn a_disk_error_says_what_failed_with_which_file() {
        let done = Path::new("/downloads").join("f.bin");
        let (part, _) = wirecatch_engine::naming::part_paths(&done);
        let error = EngineError::Io {
            action: wirecatch_engine::IoAction::Flush,
            path: part.clone(),
            source: io::ErrorKind::Other.into(),
        };
        let message = describe(&error, Path::new("/downloads"), Worked::Before).message;
        assert_eq!(
            message,
            format!(
                "Could not flush the file to the disk ({}): other error. Check the drive, then try again.",
                done.display()
            )
        );
        let resize = EngineError::Io {
            action: wirecatch_engine::IoAction::Resize,
            path: part,
            source: io::ErrorKind::Other.into(),
        };
        let message = describe(&resize, Path::new("/downloads"), Worked::Before).message;
        assert!(
            message.starts_with(&format!(
                "Could not set the size of the file ({})",
                done.display()
            )),
            "{message}"
        );
    }

    #[test]
    fn forbidden_folder_asks_for_another() {
        let e = describe(
            &EngineError::Io {
                action: wirecatch_engine::IoAction::CreateFile,
                path: "/locked/f.bin.wcpart".into(),
                source: io::ErrorKind::PermissionDenied.into(),
            },
            Path::new("/locked"),
            Worked::Never,
        );
        assert_eq!(e.fix, Some(FixAction::ChooseFolder));
        assert!(e.message.contains("locked"));
        assert_eq!(
            e.message.contains("Controlled folder access"),
            cfg!(windows),
            "{}",
            e.message
        );
    }

    fn insecure() -> EngineError {
        EngineError::InsecureRedirect {
            from: "https://example.com/f".into(),
            to: "http://example.com/f".into(),
        }
    }

    #[test]
    fn redirect_problems_are_explained() {
        let insecure = describe(&insecure(), Path::new("/d"), Worked::Before);
        assert_eq!(
            insecure.fix, None,
            "an insecure redirect must not offer a retry"
        );
        assert!(
            insecure.message.contains("unencrypted"),
            "{}",
            insecure.message
        );
        for (error, reason) in [
            (
                EngineError::TooManyRedirects { url: "u".into() },
                "never reaches the file",
            ),
            (
                EngineError::RedirectWithoutLocation {
                    status: 302,
                    url: "u".into(),
                },
                "broken redirect",
            ),
        ] {
            let told = describe(&error, Path::new("/d"), Worked::Never);
            assert_eq!(told.fix, Some(FixAction::RefreshLink));
            assert!(told.message.contains(reason), "{}", told.message);
        }
        // The app refused what the server sent (another file than the browser
        // saw, or a sign-in page): a fresh link from the page is the way out.
        let rejected = describe(
            &EngineError::TargetRejected(wirecatch_engine::PathRejected::new(
                "The server sent a web page instead of the file. Refresh the link.",
            )),
            Path::new("/d"),
            Worked::Never,
        );
        assert!(rejected.message.starts_with("The server sent a web page"));
        assert_eq!(rejected.fix, Some(FixAction::RefreshLink));
        assert_eq!(
            action(&EngineError::Internal("bug".into()), Worked::Never),
            Some(FixAction::Retry)
        );
    }

    #[test]
    fn an_untrusted_certificate_is_not_called_a_connection_problem() {
        let error = EngineError::Certificate {
            reason: "UnknownIssuer".into(),
        };
        let told = describe(&error, Path::new("/d"), Worked::Never);
        assert_eq!(
            told.message,
            "This site's security certificate could not be verified, so Wirecatch did not download from it. Check that your computer's date and time are right. If they are, the site needs to fix its certificate."
        );
        assert_eq!(told.fix, Some(FixAction::Retry));
    }

    #[test]
    fn an_untrusted_certificate_through_a_proxy_names_the_proxy() {
        let told = describe_run(
            &EngineError::Certificate {
                reason: "UnknownIssuer".into(),
            },
            Path::new("/d"),
            Worked::Never,
            ChosenBy::Person,
            Some("proxy.example:8080"),
        );
        assert_eq!(
            told.message,
            "A security certificate on this connection could not be verified, and the proxy proxy.example:8080 may be the cause. Move the download to a queue with another proxy, or check the proxy in Settings > Network."
        );
        assert_eq!(told.fix, Some(FixAction::ChangeQueue));
    }

    #[test]
    fn a_refused_link_says_who_can_open_it() {
        let error = EngineError::PrivateNetwork { url: "u".into() };
        let website = describe_run(
            &error,
            Path::new("/d"),
            Worked::Never,
            ChosenBy::Website,
            None,
        );
        assert_eq!(website.fix, Some(FixAction::RefreshLink));
        assert!(
            website.message.contains("a website gave"),
            "{}",
            website.message
        );
        // The fix is named as the person meets it: the row's button gives a
        // download a new link ("Get a fresh link", "New link"); no button is
        // called "Refresh link".
        assert!(
            website.message.contains("a new link") && !website.message.contains("Refresh link"),
            "{}",
            website.message
        );
        for own in [ChosenBy::Person, ChosenBy::LocalPage] {
            let refused = describe_run(&error, Path::new("/d"), Worked::Never, own, None);
            assert_eq!(refused.fix, None, "pasting it again would not help");
            assert!(!refused.message.contains("website"), "{}", refused.message);
        }
        for text in [
            website.message,
            private_network(ChosenBy::Person).message,
            capture_to_own_network(),
        ] {
            assert!(!text.contains('\u{2014}') && text.ends_with('.'), "{text}");
        }
    }

    #[test]
    fn messages_follow_the_house_style() {
        let errors = [
            status(403),
            status(404),
            status(500),
            status(400),
            EngineError::InvalidUrl("x".into()),
            stalled(),
            EngineError::RangeNotHonored {
                expected: 1,
                got: None,
            },
            EngineError::Cancelled,
            io(io::ErrorKind::Other.into()),
            EngineError::TooManyRedirects { url: "u".into() },
            EngineError::RedirectWithoutLocation {
                status: 302,
                url: "u".into(),
            },
            insecure(),
            EngineError::PrivateNetwork { url: "u".into() },
            EngineError::Internal("x".into()),
        ];
        for e in &errors {
            for worked in [Worked::Never, Worked::Before] {
                let m = describe(e, Path::new("/d"), worked).message;
                assert!(!m.contains('\u{2014}'), "em dash in {m}");
                assert!(m.ends_with('.'), "{m}");
            }
        }
    }
}
