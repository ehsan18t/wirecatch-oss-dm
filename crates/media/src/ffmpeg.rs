//! Running the media add-on's ffmpeg for one output file: the one place that decides whether a run made its file, removes what an unfinished run left, and names why it failed. The arguments come from [`wirecatch_streams::ffmpeg`] and [`output`](super::output); the process from [`wirecatch_streams::process`].

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wirecatch_product::PRODUCT_NAME;

use tracing::warn;
use wirecatch_engine::CancellationToken;
use wirecatch_media_formats::VideoCodec;
use wirecatch_streams::Role;
use wirecatch_streams::process::STALL_TIMEOUT;
use wirecatch_streams::process::{self, Output, RunError, RunOptions};

use crate::MediaTools;

/// How an ffmpeg run that did not fail ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// The output file is complete.
    Done,
    /// Cancelled; nothing of the output is left.
    Cancelled,
}

/// Why ffmpeg did not make its output file.
#[derive(Debug, thiserror::Error)]
pub enum FfmpegError {
    /// The add-on's ffmpeg could not be started.
    #[error("ffmpeg could not be started")]
    Start(#[source] io::Error),
    /// ffmpeg ran and failed; the reason is all it wrote that was kept, since its last line is rarely the cause.
    #[error("{reason}")]
    Failed {
        /// What ffmpeg said.
        reason: String,
    },
    /// ffmpeg reported nothing for this long and was stopped.
    #[error("ffmpeg reported nothing for {} seconds", .0.as_secs())]
    Stalled(Duration),
    /// ffmpeg ran past its time limit and was stopped.
    #[error("ffmpeg took longer than {} seconds", .0.as_secs())]
    TimedOut(Duration),
    /// This ffmpeg has no encoder for the codec.
    #[error("this ffmpeg has no {} encoder", .0.label())]
    NoEncoder(VideoCodec),
    /// A downloaded file could not be read to recognize its format.
    #[error("the downloaded {} could not be read", .role.name())]
    Unreadable {
        /// Which download.
        role: Role,
        /// Why.
        #[source]
        source: io::Error,
    },
    /// Recognizing a downloaded file's format panicked, a bug, or was stopped as the app closed.
    #[error("recognizing the downloaded {} stopped unexpectedly ({error})", .role.name())]
    Task {
        /// Which download.
        role: Role,
        /// How the task ended.
        error: tokio::task::JoinError,
    },
    /// A downloaded file is in no format ffmpeg may read it as, so ffmpeg was not started.
    #[error("the downloaded {} is in no format {app} lets ffmpeg read", .role.name(), app = PRODUCT_NAME)]
    UnknownFormat {
        /// Which download.
        role: Role,
    },
    /// The ffmpeg program has no folder to run in.
    #[error("{} is not in a folder", .0.display())]
    NoFolder(PathBuf),
    /// A file's path cannot be given to ffmpeg, so ffmpeg was not started.
    #[error(transparent)]
    Path(#[from] wirecatch_streams::ffmpeg::FileArgumentError),
}

/// The folder ffmpeg runs in: its own. Every path it gets is absolute, and a download's work folder can be too long for Windows to start a program in.
pub(crate) fn ffmpeg_dir(program: &Path) -> Result<&Path, FfmpegError> {
    program
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| FfmpegError::NoFolder(program.to_path_buf()))
}

/// Runs the add-on's ffmpeg with `args` to make `output`, passing each line of its progress report to `on_progress`. It counts as done only when ffmpeg succeeded and the file is there; whenever it ends otherwise, a partial `output` is removed. A run that reports nothing for [`STALL_TIMEOUT`] is stopped; `timeout` limits the whole run when given.
pub(crate) async fn run(
    tools: &MediaTools,
    args: &[OsString],
    output: &Path,
    timeout: Option<Duration>,
    cancel: &CancellationToken,
    mut on_progress: impl FnMut(&str),
) -> Result<Finished, FfmpegError> {
    let dir = ffmpeg_dir(&tools.ffmpeg)?;
    let mut options = RunOptions::lines()
        .with_idle_timeout(STALL_TIMEOUT)
        .watching(output.to_path_buf());
    if let Some(timeout) = timeout {
        options = options.with_timeout(timeout);
    }
    let ran = process::run(&tools.ffmpeg, args, dir, options, cancel, |from, line| {
        if from == Output::Stdout {
            on_progress(line);
        }
    })
    .await;
    let result = match ran {
        Ok(ran) if ran.success() && is_file(output).await => return Ok(Finished::Done),
        Ok(ran) => Err(FfmpegError::Failed {
            reason: ran.all_said(),
        }),
        Err(RunError::Cancelled) => Ok(Finished::Cancelled),
        Err(RunError::Start { source, .. }) => Err(FfmpegError::Start(source)),
        Err(RunError::Stalled { quiet, .. }) => Err(FfmpegError::Stalled(quiet)),
        Err(RunError::TimedOut { limit, .. }) => Err(FfmpegError::TimedOut(limit)),
        Err(other) => Err(FfmpegError::Failed {
            reason: other.to_string(),
        }),
    };
    remove(output).await;
    result
}

/// Whether `path` is a file, asked off the async threads.
async fn is_file(path: &Path) -> bool {
    tokio::fs::metadata(path).await.is_ok_and(|m| m.is_file())
}

/// Removes an unfinished file; one that is not there is fine, and a failure is logged (it is in the download's work folder, which goes when the download ends).
pub(crate) async fn remove(path: &Path) {
    match tokio::fs::remove_file(path).await {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => warn!(path = %path.display(), error = %e, "could not remove an unfinished file"),
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! A real ffmpeg for the tests that need one, and a way to make media with it.

    use std::path::Path;

    pub(crate) use wirecatch_test_support::real_ffmpeg;

    /// What ffmpeg says about `path` (its streams, chapters and tags).
    pub(crate) fn describe(ffmpeg: &Path, path: &Path) -> String {
        let out = std::process::Command::new(ffmpeg)
            .args(["-hide_banner", "-i"])
            .arg(path)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    /// Makes `path` with `ffmpeg` and `args`, failing the test if it cannot.
    pub(crate) fn make(ffmpeg: &Path, args: &[&str], path: &Path) {
        let status = std::process::Command::new(ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(args)
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "could not make {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_runs_in_its_own_folder_and_needs_one() {
        assert_eq!(
            ffmpeg_dir(Path::new("/addons/media/ffmpeg/ffmpeg")).unwrap(),
            Path::new("/addons/media/ffmpeg")
        );
        assert!(matches!(
            ffmpeg_dir(Path::new("ffmpeg")),
            Err(FfmpegError::NoFolder(_))
        ));
    }

    #[tokio::test]
    async fn a_missing_ffmpeg_is_a_start_error_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out.mkv");
        let tools = MediaTools::for_test(&dir.path().join("no-such-ffmpeg"));
        let result = run(
            &tools,
            &[],
            &output,
            None,
            &CancellationToken::new(),
            |_| {},
        )
        .await;
        assert!(matches!(result, Err(FfmpegError::Start(_))), "{result:?}");
        assert!(!output.exists());
    }
}
