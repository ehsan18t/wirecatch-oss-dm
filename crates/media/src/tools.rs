use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::convert::EncoderCatalog;

/// The media add-on's programs, as media runs them.
#[derive(Debug, Clone)]
pub struct MediaTools {
    pub ytdlp: PathBuf,
    pub ffmpeg: PathBuf,
    pub deno: PathBuf,
    pub ytdlp_cache: PathBuf,
    /// The PhantomJS stand-in yt-dlp gets (D281); `None` when the app was installed without it.
    pub phantomjs: Option<PathBuf>,
    /// Set for every clone when a program could not be started (an antivirus took it, say), so
    /// the manager looks at the files again instead of trusting what it found.
    broken: Arc<AtomicBool>,
    /// Shared by every clone; asked again when the add-on is looked at again.
    encoders: Arc<EncoderCatalog>,
}

impl PartialEq for MediaTools {
    fn eq(&self, other: &Self) -> bool {
        (&self.ytdlp, &self.ffmpeg, &self.deno) == (&other.ytdlp, &other.ffmpeg, &other.deno)
    }
}

impl Eq for MediaTools {}

impl MediaTools {
    /// Starts a fresh encoder catalog and checks for the PhantomJS stand-in on disk.
    #[must_use]
    pub fn new(ytdlp: PathBuf, ffmpeg: PathBuf, deno: PathBuf, ytdlp_cache: PathBuf) -> Self {
        Self {
            ytdlp,
            ffmpeg,
            deno,
            ytdlp_cache,
            phantomjs: crate::phantomjs::installed(),
            broken: Arc::default(),
            encoders: Arc::default(),
        }
    }

    pub fn mark_broken(&self) {
        self.broken.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn encoders(&self) -> &EncoderCatalog {
        &self.encoders
    }

    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    #[cfg(test)]
    #[must_use]
    pub fn for_test(ffmpeg: &std::path::Path) -> Self {
        Self::new(
            PathBuf::from("yt-dlp"),
            ffmpeg.to_path_buf(),
            PathBuf::from("deno"),
            PathBuf::from("yt-dlp-cache"),
        )
    }
}
