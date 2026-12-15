//! Letting yt-dlp download formats Wirecatch cannot download itself, and finding the file it saved.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tracing::debug;
use wirecatch_engine::CancellationToken;
use wirecatch_engine::numeric::f64_to_u64;
use wirecatch_streams::process::{self, Output, RunError, RunOptions, STALL_TIMEOUT};

use super::cookies::CookiesFile;
use super::guard::Guard;
use super::{
    Attempt, BrowserRoute, Context, RoutedHosts, YtDlpError, common_args, refused, refused_address,
    start_guard, without_cookies,
};
use crate::MediaProgress;
use crate::output::Container;

/// The longest extension a finished file of yt-dlp's may have.
const MAX_RESULT_EXT: usize = 10;

/// Relative to yt-dlp's home path.
const OUTPUT_TEMPLATE: &str = "media.%(ext)s";
const OUTPUT_DIR_ENV: &str = "WIRECATCH_YTDLP_OUTPUT_DIR";

/// How a download by yt-dlp itself ended without failing.
#[derive(Debug)]
pub enum Fetched {
    Done(PathBuf),
    Cancelled,
}

/// The fields of yt-dlp's progress lines after [`PROGRESS_MARK`], in the order [`progress_report`] reads them.
const PROGRESS_FIELDS: &str = "%(progress.downloaded_bytes)s %(progress.total_bytes)s %(progress.total_bytes_estimate)s %(info.format_id)s";

/// Prefix of the progress lines asked of yt-dlp.
const PROGRESS_MARK: &str = "wcprogress";

/// Lets yt-dlp download format selection `format` into `work` (for streams
/// Wirecatch cannot download itself), reporting progress into `progress`.
///
/// On YouTube it runs without the browser's cookies first, like [`extract`](super::extract),
/// and with them only if yt-dlp failed that way; the parts it saved are kept.
pub async fn download(
    ctx: &Context<'_>,
    format: &str,
    merge_into: Option<Container>,
    work: &Path,
    progress: &MediaProgress,
    cancel: &CancellationToken,
) -> Result<Fetched, YtDlpError> {
    match download_as_asked(ctx, format, merge_into, work, progress, cancel).await {
        Err(Attempt::BrowserFailed(error)) => {
            debug!(%error, "the browser made no answer to a request; downloading directly");
            let direct = super::without_browser(ctx);
            download_as_asked(&direct, format, merge_into, work, progress, cancel).await
        }
        fetched => fetched,
    }
    .map_err(Attempt::into_error)
}

async fn download_as_asked(
    ctx: &Context<'_>,
    format: &str,
    merge_into: Option<Container>,
    work: &Path,
    progress: &MediaProgress,
    cancel: &CancellationToken,
) -> Result<Fetched, Attempt> {
    if let Some(anonymous) = without_cookies(ctx) {
        match download_once(&anonymous, format, merge_into, work, progress, cancel).await {
            Err(Attempt::NeedsSignIn(error)) => {
                debug!(%error, "downloading needs the browser's sign-in; trying with it");
            }
            fetched => return fetched,
        }
    }
    download_once(ctx, format, merge_into, work, progress, cancel).await
}

/// The run's browser route for the page's own host only: the run reads the page again through the browser, and downloads the video directly (D282).
fn page_host_only(ctx: &Context<'_>) -> Option<BrowserRoute> {
    let route = ctx.browser?;
    Some(BrowserRoute {
        reader: route.reader.clone(),
        hosts: RoutedHosts::Page(ctx.page.host_str()?.to_owned()),
    })
}

async fn download_once(
    ctx: &Context<'_>,
    format: &str,
    merge_into: Option<Container>,
    work: &Path,
    progress: &MediaProgress,
    cancel: &CancellationToken,
) -> Result<Fetched, Attempt> {
    super::make_dir(ctx.temp_dir).await?;
    let scratch = super::make_scratch(ctx.temp_dir).await?;
    let page_only = page_host_only(ctx);
    let guard = start_guard(&Context {
        browser: page_only.as_ref(),
        ..*ctx
    })
    .await?;
    let guard_url = guard.as_ref().map(Guard::url);
    let ctx = &Context {
        proxy: guard_url.as_deref().or(ctx.proxy),
        ..*ctx
    };
    let trusted = super::trust(guard.as_ref(), scratch.path()).await?;
    let cookies = CookiesFile::create(ctx).await?;
    let mut args = download_args(ctx, cookies.as_ref(), format, merge_into);
    if trusted.is_some() {
        args.splice(0..0, super::Trusted::args());
    }
    let mut environment = super::run_environment(ctx, scratch.path(), trusted.as_ref());
    environment.push((OUTPUT_DIR_ENV.into(), Some(work.as_os_str().into())));
    let mut printed = None::<PathBuf>;
    let result = process::run(
        &ctx.tools.ytdlp,
        &args,
        scratch.path(),
        RunOptions::lines()
            .with_idle_timeout(STALL_TIMEOUT)
            .watching(work.to_path_buf())
            .with_environment(environment),
        cancel,
        |output, line| {
            if let Some(report) = line
                .trim()
                .strip_prefix(PROGRESS_MARK)
                .filter(|_| output == Output::Stdout)
            {
                if let Some((done, total, format)) = progress_report(report) {
                    progress.set_own(format, done, total);
                }
            } else if let Some(path) = printed_output(output, line, work) {
                printed = Some(path);
            }
        },
    )
    .await;
    CookiesFile::delete(cookies).await;
    scratch.delete().await;
    let ran = match result {
        Ok(ran) => ran,
        Err(RunError::Cancelled) => return Ok(Fetched::Cancelled),
        Err(e) => return Err(YtDlpError::from_run(e).into()),
    };
    if !ran.success() {
        return Err(if guard.as_ref().is_some_and(Guard::refused_any) {
            YtDlpError::LocalNetwork.into()
        } else if let Some(address) = ran.stderr.error_line().and_then(refused_address) {
            super::failed_through(guard.as_ref(), refused(&ran).of_address(address))
        } else if ran.stderr.error_line().is_some_and(output_path_is_too_long) {
            YtDlpError::OutputPathTooLong.into()
        } else {
            super::failed_through(guard.as_ref(), refused(&ran))
        });
    }
    let work = work.to_path_buf();
    let found = wirecatch_engine::task::spawn_blocking(move || {
        printed
            .and_then(|p| confirmed_output(&p, &work))
            .or_else(|| largest_result(&work))
    })
    .await
    .map_err(YtDlpError::Task)?;
    found
        .map(Fetched::Done)
        .ok_or_else(|| YtDlpError::NothingSaved.into())
}

/// The containers yt-dlp may merge into, first that fits: `container`, else Matroska, which holds anything.
fn merge_formats(container: Container) -> String {
    let wanted = container.ext();
    if container == Container::Mkv {
        wanted.to_owned()
    } else {
        format!("{wanted}/{}", Container::Mkv.ext())
    }
}

/// yt-dlp's arguments to download `format` of the page into the folder it runs in as
/// `media.<ext>`, reporting progress and printing the finished file's path.
fn download_args(
    ctx: &Context<'_>,
    cookies: Option<&CookiesFile>,
    format: &str,
    merge_into: Option<Container>,
) -> Vec<OsString> {
    let mut args = common_args(ctx, cookies);
    if let Some(limit) = ctx.rate_limit {
        args.push("--limit-rate".into());
        args.push(limit.to_string().into());
    }
    if let Some(container) = merge_into {
        args.push("--merge-output-format".into());
        args.push(merge_formats(container).into());
    }
    let progress_template = format!("download:{PROGRESS_MARK} {PROGRESS_FIELDS}");
    for arg in [
        "-f",
        format,
        "--no-simulate",
        "--newline",
        "--progress",
        "--progress-template",
        &progress_template,
        "--print",
        "after_move:filepath",
    ] {
        args.push(arg.into());
    }
    // yt-dlp expands the variable once, so template or variable syntax inside the folder stays literal.
    args.extend([
        "--paths".into(),
        format!("${OUTPUT_DIR_ENV}").into(),
        "-o".into(),
        OUTPUT_TEMPLATE.into(),
    ]);
    args.push("--".into());
    args.push(ctx.page.as_str().into());
    args
}

fn output_path_is_too_long(line: &str) -> bool {
    let error = line.strip_prefix("ERROR: ").unwrap_or(line);
    let system = error
        .strip_prefix("unable to open for writing:")
        .unwrap_or(error)
        .trim_start();
    system.starts_with("[Errno 36]") || system.starts_with("[WinError 206]")
}

/// The bytes done, when known the total (exact, else estimated), and the format, from a
/// progress report yt-dlp printed after [`PROGRESS_MARK`]. Byte counts are
/// read as yt-dlp prints them; a report whose bytes done are not a count is
/// ignored rather than read as zero.
fn progress_report(report: &str) -> Option<(u64, Option<u64>, &str)> {
    let mut fields = report.split_whitespace();
    let mut number = || {
        fields
            .next()
            .and_then(|n| n.parse::<f64>().ok())
            .and_then(f64_to_u64)
    };
    let (done, total, estimate) = (number()?, number(), number());
    let format = fields.next().unwrap_or_default();
    Some((done, total.or(estimate).filter(|t| *t > 0), format))
}

/// The path of the finished file in a line yt-dlp printed (`--print
/// after_move:filepath`): from standard output only (a site's text in a
/// warning on standard error is never taken for it), a path straight
/// inside `work` (or the name alone, which is relative to it) named `media.<ext>`, as the output template asks, with no
/// `..` in it. Anything else is not taken for the result.
fn printed_output(output: Output, line: &str, work: &Path) -> Option<PathBuf> {
    if output != Output::Stdout {
        return None;
    }
    let path = work.join(line.trim());
    let plain = !path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir));
    (plain && path.parent() == Some(work) && is_result_name(&path)).then_some(path)
}

/// Whether `path`'s file name is `media.<ext>`, the name the output template
/// gives the finished file (`ext` being letters and digits only, so no partial
/// or fragment file).
fn is_result_name(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_prefix("media."))
        .is_some_and(|ext| {
            (1..=MAX_RESULT_EXT).contains(&ext.len())
                && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        })
}

/// `path` if it really is a file straight inside `work`, once links and the
/// like are resolved on both. Blocks on the disk.
fn confirmed_output(path: &Path, work: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let work = std::fs::canonicalize(work).ok()?;
    (real.parent() == Some(work.as_path()) && is_result_name(&real) && real.is_file())
        .then(|| path.to_path_buf())
}

/// The largest finished file yt-dlp left in `work` (not a partial one), checked
/// like a printed path. Blocks on the disk.
fn largest_result(work: &Path) -> Option<PathBuf> {
    std::fs::read_dir(work)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| is_result_name(p))
        .filter_map(|p| confirmed_output(&p, work))
        .filter_map(|p| Some((std::fs::metadata(&p).ok()?.len(), p)))
        .max_by_key(|(len, _)| *len)
        .map(|(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn real_ytdlp_downloads_into_the_literal_work_folder()
    -> wirecatch_test_support::TestResult {
        use wirecatch_test_support::files::FileServer;
        use wirecatch_test_support::{PATIENCE, real_ytdlp};

        let Some(program) = real_ytdlp() else {
            return Ok(());
        };
        let dir = tempfile::tempdir()?;
        let name = format!("100% ${OUTPUT_DIR_ENV} %{OUTPUT_DIR_ENV}% %(title)s");
        let work = dir
            .path()
            .join("nested".repeat(16))
            .join("nested".repeat(16))
            .join(name);
        assert!(work.as_os_str().len() > 260);
        std::fs::create_dir_all(&work)?;
        let server = FileServer::start().await;
        let bytes = b"media fixture";
        server.put("sample.mp4", bytes.as_slice());
        let mut tools = crate::MediaTools::for_test(Path::new("ffmpeg"));
        tools.ytdlp = program;
        tools.ytdlp_cache = dir.path().join("cache");
        let page = server.url("sample.mp4");
        let ctx = Context {
            tools: &tools,
            page: &page,
            cookies: None,
            user_agent: None,
            temp_dir: dir.path(),
            timeout: PATIENCE,
            proxy: Some(""),
            rate_limit: None,
            off_local_network: false,
            browser: None,
        };
        let progress = MediaProgress::default();
        let cancel = CancellationToken::new();
        let fetched = tokio::time::timeout(
            PATIENCE,
            download(&ctx, "best", None, &work, &progress, &cancel),
        )
        .await??;
        let Fetched::Done(result) = fetched else {
            return Err("yt-dlp did not finish".into());
        };
        assert_eq!(result, work.join("media.mp4"));
        assert_eq!(std::fs::read(result)?, bytes);
        Ok(())
    }

    #[test]
    fn only_an_operating_system_path_error_suggests_a_shorter_folder() {
        assert!(output_path_is_too_long(
            "ERROR: unable to open for writing: [Errno 36] File name too long: 'media.mp4'"
        ));
        assert!(output_path_is_too_long(
            "ERROR: [WinError 206] The filename or extension is too long: 'media.mp4'"
        ));
        assert!(!output_path_is_too_long(
            "ERROR: missing video named file name too long"
        ));
    }

    /// The value yt-dlp is given for `option` when it merges into `merge_into`.
    fn value_of(option: &str, merge_into: Option<Container>) -> Option<String> {
        let tools = crate::MediaTools::for_test(Path::new("ffmpeg"));
        let page = wirecatch_engine::Url::parse("https://example.com/watch").unwrap();
        let ctx = Context {
            tools: &tools,
            page: &page,
            cookies: None,
            user_agent: None,
            temp_dir: Path::new("temp"),
            timeout: std::time::Duration::from_secs(1),
            proxy: None,
            rate_limit: Some(2048),
            off_local_network: false,
            browser: None,
        };
        let args = download_args(&ctx, None, "best", merge_into);
        args.iter()
            .position(|a| a == option)
            .and_then(|at| args.get(at + 1))
            .and_then(|a| a.to_str())
            .map(str::to_owned)
    }

    #[test]
    fn a_speed_limit_is_passed_in_bytes_per_second() {
        assert_eq!(value_of("--limit-rate", None).as_deref(), Some("2048"));
    }

    /// yt-dlp reads `%` and `$` anywhere in its output template, so no folder or title may reach it.
    #[test]
    fn the_output_template_names_no_folder() {
        assert_eq!(value_of("-o", None).as_deref(), Some("media.%(ext)s"));
    }

    /// A typed extension can name a container the tracks do not fit, and yt-dlp would refuse it on every retry: Matroska holds them all.
    #[test]
    fn a_merge_may_always_fall_back_to_matroska() {
        let merged_as = |container| value_of("--merge-output-format", Some(container));
        assert_eq!(merged_as(Container::Webm).as_deref(), Some("webm/mkv"));
        assert_eq!(merged_as(Container::Mp4).as_deref(), Some("mp4/mkv"));
        assert_eq!(merged_as(Container::Mkv).as_deref(), Some("mkv"));
    }

    #[test]
    fn the_result_path_is_taken_only_from_stdout_and_only_inside_the_work_folder() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("clip.mp4.wcmedia");
        std::fs::create_dir_all(&work).unwrap();
        let good = work.join("media.mp4");
        let line = good.to_string_lossy().into_owned();
        assert_eq!(
            printed_output(Output::Stdout, &line, &work),
            Some(good.clone())
        );
        // Standard error never names the result.
        assert_eq!(printed_output(Output::Stderr, &line, &work), None);
        // The output template is relative, so yt-dlp may print the name alone.
        assert_eq!(
            printed_output(Output::Stdout, "media.mp4", &work),
            Some(work.join("media.mp4"))
        );
        let outside = dir.path().join("media.mp4");
        let climbing = work.join("..").join("media.mp4");
        let nested = work.join("sub").join("media.mp4");
        for bad in [
            outside.to_string_lossy().into_owned(),
            climbing.to_string_lossy().into_owned(),
            nested.to_string_lossy().into_owned(),
            work.join("media.mp4.part").to_string_lossy().into_owned(),
            work.join("media.f137.mp4").to_string_lossy().into_owned(),
            work.join("secret.txt").to_string_lossy().into_owned(),
            "WARNING: see https://example.com".to_string(),
        ] {
            assert_eq!(printed_output(Output::Stdout, &bad, &work), None, "{bad}");
        }
    }

    #[test]
    fn a_result_must_really_be_a_file_in_the_work_folder() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        // Not there yet.
        assert_eq!(confirmed_output(&work.join("media.mp4"), &work), None);
        std::fs::write(work.join("media.mp4"), b"video").unwrap();
        std::fs::write(work.join("media.webm"), b"finished video").unwrap();
        std::fs::write(work.join("media.mp4.part"), b"partial, but larger").unwrap();
        assert_eq!(
            confirmed_output(&work.join("media.mp4"), &work),
            Some(work.join("media.mp4"))
        );
        assert_eq!(largest_result(&work), Some(work.join("media.webm")));
        // A folder by the right name is not a file.
        std::fs::create_dir(work.join("media.mkv")).unwrap();
        assert_eq!(confirmed_output(&work.join("media.mkv"), &work), None);
    }

    /// A link named like the result that points elsewhere is refused, whether printed or found by looking in the folder.
    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_work_folder_is_not_the_result() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let secret = dir.path().join("secret.mp4");
        std::fs::write(&secret, b"someone else's file").unwrap();
        std::os::unix::fs::symlink(&secret, work.join("media.mp4")).unwrap();
        assert_eq!(confirmed_output(&work.join("media.mp4"), &work), None);
        assert_eq!(largest_result(&work), None);
    }

    /// Progress reports give the bytes done and the total, exact or else
    /// estimated; a report whose bytes done are not a count is ignored.
    #[test]
    fn progress_reports_are_read_as_counts() {
        assert_eq!(progress_report("10 20 NA 137"), Some((10, Some(20), "137")));
        assert_eq!(
            progress_report("10 NA 30.0 140"),
            Some((10, Some(30), "140"))
        );
        assert_eq!(progress_report("10 NA NA"), Some((10, None, "")));
        assert_eq!(progress_report("10 0 0 137"), Some((10, None, "137")));
        assert_eq!(progress_report("-5 20 NA"), None);
        assert_eq!(progress_report("NA 20 NA"), None);
        assert_eq!(progress_report(""), None);
    }
}
