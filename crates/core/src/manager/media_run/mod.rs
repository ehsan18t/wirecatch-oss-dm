//! Running a media download: a stream through `wirecatch-streams`, or a page's
//! formats, from a recent reading or found again with yt-dlp (their addresses expire), downloaded by
//! the engine or `wirecatch-streams`, then joined with ffmpeg. Formats neither
//! can download are left to yt-dlp itself.
//!
//! Parts live in `<file>.wcmedia/` until the file is complete, so pausing,
//! failing or restarting keeps them; a part finished in an earlier run is not
//! downloaded again.

mod extras;
mod network;
mod page;
mod placement;
mod save;
#[cfg(test)]
mod tests;
mod workdir;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use wirecatch_addons::Check;
use wirecatch_engine::{CancellationToken, DownloadOptions, FileWork, Url};
use wirecatch_media::MediaTools;
use wirecatch_media::describe;
use wirecatch_media::output::OutputJob;
use wirecatch_media::ytdlp::FormatId;
use wirecatch_media::{MediaJob, MediaProgress, Pick};
use wirecatch_protocol::DownloadId;
use wirecatch_protocol::app::UserError;
use wirecatch_sites::local_network::{self, ChosenBy};
use wirecatch_streams::{Choice, StreamProgress, StreamRequest};

pub(super) use self::network::ytdlp_off_local_network;
use self::page::run_page;
use self::placement::{Reserve, Taken, finish, waiting_to_place};
use super::Manager;
use super::failure_log::{Details, MediaFailure};
use super::media::media_options;
use super::page_readings::PageReadings;
use super::policy::RunPolicy;
use super::run::{MediaDone, RunEnd};
use super::state::{Gauge, State};
use crate::clock::Clock;
use crate::headers::Origin;

/// Everything a media run needs, copied out of the manager's state.
struct Job {
    output: PathBuf,
    url: Url,
    origin: Origin,
    /// Who chose the link, which decides the rule for the local network.
    chosen_by: ChosenBy,
    /// Whose segments a stream's work folder holds, for [`StreamRequest::work_owner`].
    work_owner: String,
    /// The quality in words the row was chosen at, for when the page stops listing its formats.
    quality: String,
    tools: Option<MediaTools>,
    options: DownloadOptions,
    temp_dir: PathBuf,
    timeout: Duration,
    /// The pauses before each automatic try with fresh addresses; see
    /// [`ManagerConfig::media_refresh_delays`](crate::ManagerConfig::media_refresh_delays).
    refresh_delays: Arc<[Duration]>,
    /// Tells the time of the next try, shown while waiting for it.
    clock: Arc<dyn Clock>,
    /// Recent readings of pages, so a start soon after the last one does not read the page again.
    readings: Arc<PageReadings>,
    reading_owner: DownloadId,
    suffixes: Arc<wirecatch_sites::public_suffix::SuffixList>,
    /// Reserves a path for the finished file among the paths other downloads
    /// hold; `false` if one of them holds it already.
    reserve: Reserve,
    /// Called before its finished file is put in place, so a restart after that knows the file is this download's.
    placing: Arc<dyn Fn() + Send + Sync>,
    /// The run's, shared by its engine downloads.
    file_work: FileWork,
    /// What happens when its name is taken by a file in the folder (D96).
    taken: Taken,
    /// The browser its page reads go through (D282).
    browser: Option<wirecatch_media::ytdlp::BrowserRoute>,
}

impl Manager {
    /// Reserves and releases the paths download `id`'s finished file may take, among the paths other downloads hold.
    fn reserve_for(&self, id: DownloadId) -> Reserve {
        let manager = Arc::downgrade(&self.inner);
        Arc::new(move |path: &Path, take: bool| {
            Manager::from_weak(&manager).is_some_and(|m| {
                let mut state = m.lock();
                if take {
                    state.claimed.reserve(path, id)
                } else {
                    state.claimed.release(path, id);
                    true
                }
            })
        })
    }

    /// Starts media download `id` (the caller checked every limit).
    pub(super) fn start_media_run(
        &self,
        state: &mut State,
        id: DownloadId,
        run_id: u64,
        answered: CancellationToken,
        job: MediaJob,
        policy: RunPolicy,
    ) {
        let Some(entry) = state.downloads.get(&id) else {
            return;
        };
        let Ok(url) = Url::parse(&entry.row.url) else {
            self.fail_to_start(state, id, wirecatch_messages::invalid_link());
            return;
        };
        if local_network::refuses_address(entry.chosen_by, &url) {
            let error = wirecatch_messages::private_network(entry.chosen_by);
            self.fail_to_start(state, id, error);
            return;
        }
        let mut options = media_options(
            &entry.origin,
            entry.chosen_by.private_network(),
            policy.proxy,
        );
        options.connections = policy.connections;
        options.rate_limiters = policy.limiters;
        options.retry_backoff = policy.retry_backoff;
        options.host_pace = Some(policy.host_pace);
        let tools = state.addon.tools.clone();
        let manager = Arc::downgrade(&self.inner);
        let quality = entry.row.media.as_ref().map(|m| m.quality.clone());
        let work = Job {
            output: entry.path().to_path_buf(),
            url: url.clone(),
            origin: entry.origin.clone(),
            chosen_by: entry.chosen_by,
            work_owner: workdir::stream_owner(&url, &state.suffixes),
            quality: quality.unwrap_or_default(),
            tools: state.addon.tools.clone(),
            options,
            temp_dir: self.inner.temp_dir.clone(),
            timeout: self.inner.media_timeout,
            refresh_delays: self.inner.media_refresh_delays.clone(),
            clock: self.inner.clock.clone(),
            readings: self.inner.page_readings.clone(),
            reading_owner: id,
            suffixes: state.suffixes.clone(),
            reserve: self.reserve_for(id),
            placing: {
                let manager = Arc::downgrade(&self.inner);
                Arc::new(move || {
                    if let Some(manager) = Manager::from_weak(&manager) {
                        manager.begin_placing(id);
                    }
                })
            },
            file_work: FileWork::new(),
            taken: Taken::of(entry.destination.choice, state.settings.when_file_exists),
            browser: self.browser_route(state, &entry.origin, &url),
        };
        self.launch(
            state,
            id,
            run_id,
            answered,
            move |cancel, file_work, host_progress| {
                let mut work = Job { file_work, ..work };
                work.options.host_progress = Some(host_progress);
                let progress = Arc::new(MediaProgress::default());
                let gauge = Gauge::Media(progress.clone());
                (gauge, async move {
                    let end = run(work, job, &progress, &cancel).await;
                    if tools.is_some_and(|t| t.is_broken())
                        && let Some(manager) = Manager::from_weak(&manager)
                    {
                        // A program that would not start: check every file closely.
                        manager.spawn_addon_rescan(Check::Hashes);
                    }
                    RunEnd::Media(end)
                })
            },
        );
    }
}

async fn run(
    job: Job,
    what: MediaJob,
    progress: &MediaProgress,
    cancel: &CancellationToken,
) -> Result<MediaDone, MediaFailure> {
    let work = wirecatch_media::work_dir(&job.output);
    if let Some((file, sidecars)) = waiting_to_place(&work, &job.url).await {
        return Ok(finish(&file, &job, &work, &sidecars).await?);
    }
    let result = match what {
        MediaJob::Stream { video, audio } => run_stream(&job, video, audio, progress, cancel).await,
        MediaJob::Page {
            video,
            audio,
            output,
            keep_ext,
            conversion_failed: _,
        } => {
            let page = PageJob {
                video,
                audio,
                output: output.map(|o| *o),
                keep_ext,
            };
            run_page(&job, &page, progress, cancel).await
        }
        MediaJob::Unreadable => return Err(wirecatch_media::unreadable().into()),
    };
    match result {
        Err(_) if cancel.is_cancelled() => Ok(MediaDone::Paused),
        other => other,
    }
}

fn choice(pick: Pick) -> Choice {
    match pick {
        Pick::Auto => Choice::Auto,
        Pick::Track(id) => Choice::Track(id),
        Pick::Skip => Choice::Skip,
    }
}

async fn run_stream(
    job: &Job,
    video: Pick,
    audio: Pick,
    progress: &MediaProgress,
    cancel: &CancellationToken,
) -> Result<MediaDone, MediaFailure> {
    // The stream is saved in the work folder first and put in place by
    // `finish`, which marks it as downloaded from the internet before it is
    // ever at its final name.
    let work = wirecatch_media::work_dir(&job.output);
    tokio::fs::create_dir_all(&work)
        .await
        .map_err(|e| disk(&e, &job.output))?;
    workdir::hide(&work).await;
    let staged = work.join(job.output.file_name().unwrap_or_else(|| "stream".as_ref()));
    let request = stream_request(job, &staged, video, audio);
    let stream = Arc::new(StreamProgress::default());
    progress.add_stream(stream.clone());
    match wirecatch_streams::download(request, stream, cancel.clone()).await {
        Ok(wirecatch_streams::Outcome::Completed { path, .. }) => {
            Ok(finish(&path, job, &work, &[]).await?)
        }
        Ok(_) | Err(wirecatch_streams::Error::Cancelled) => Ok(MediaDone::Paused),
        Err(e) => Err(Details::stream(&e).with_error(describe::stream(
            &e,
            job.output.parent().unwrap_or(Path::new("")),
            job.tools.as_ref(),
            job.chosen_by,
        ))),
    }
}

/// What stream job `job` asks of `wirecatch-streams`, saving at `staged`.
fn stream_request(job: &Job, staged: &Path, video: Pick, audio: Pick) -> StreamRequest {
    let mut request = StreamRequest::new(job.url.clone(), staged, job.chosen_by.private_network());
    request.video = choice(video);
    request.audio = choice(audio);
    request.ffmpeg = job.tools.as_ref().map(|t| t.ffmpeg.clone());
    request.options = job.options.clone();
    request.file_work = job.file_work.clone();
    request.work_owner.clone_from(&job.work_owner);
    request
}

/// A part's role, which names its file in the work folder.
const ROLES: [&str; 2] = ["video", "audio"];

/// Why one attempt at a page's video did not finish.
#[derive(Debug)]
enum PageError {
    /// The server refused a format's address or said it expired (`status`,
    /// when it answered with one). Reading the page again gives fresh
    /// addresses, which usually work at once.
    Refused(Box<Details>),
    Failed(MediaFailure),
    Delegate,
}

impl From<UserError> for PageError {
    fn from(error: UserError) -> Self {
        PageError::Failed(error.into())
    }
}

/// What a page's video downloads and how it is saved.
struct PageJob {
    video: Option<FormatId>,
    audio: Option<FormatId>,
    output: Option<OutputJob>,
    keep_ext: Option<String>,
}

fn disk(error: &std::io::Error, near: &Path) -> UserError {
    let folder = near.parent().unwrap_or(near);
    wirecatch_messages::disk(error, folder)
}
