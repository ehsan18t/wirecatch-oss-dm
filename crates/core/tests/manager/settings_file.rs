//! Acceptance 5: settings exported on one machine and imported on another (with a
//! different home folder) come back with folders resolved for the new machine.

use wirecatch_core::{CoreError, SettingsFileError};
use wirecatch_protocol::app::{
    AddonId, Category, PortablePath, Queue, QueueSettings, Schedule, Setting, TimeOfDay, UiEvent,
};
use wirecatch_settings::DEFAULT_QUEUE_ID;

use crate::common::{Harness, TestResult, tune};

fn absolute(path: &std::path::Path) -> PortablePath {
    PortablePath(path.to_string_lossy().into_owned())
}

/// Sets `here` up as someone would before exporting: a scheduled, limited
/// queue for the night that captures go to, folders inside the standard ones
/// and a speed limit. Returns the night queue.
fn set_up_first_machine(here: &Harness) -> TestResult<Queue> {
    let night = here.manager.create_queue(QueueSettings::new("Night"))?;
    let night = Queue {
        settings: QueueSettings {
            max_concurrent: Setting::Own(4),
            speed_limit: Setting::Own(500_000),
            schedule: Some(Schedule {
                start: TimeOfDay { hour: 1, minute: 0 },
                stop: Some(TimeOfDay {
                    hour: 6,
                    minute: 30,
                }),
                days: vec![],
            }),
            ..night.settings
        },
        ..night
    };
    here.manager
        .update_queue(night.id, night.settings.clone())?;
    let downloads = here.folders.downloads.clone();
    let videos = here.folders.videos.clone();
    tune(&here.manager, |s| {
        s.default_folder = absolute(&downloads.join("Stuff"));
        if let Some(video) = s
            .categories
            .iter_mut()
            .find(|r| r.category == Category::Video)
        {
            video.folder = absolute(&videos.join("Clips"));
        }
        s.global_speed_limit = Some(2_000_000);
        s.extension.ask_before_download = true;
        s.extension.default_queue = night.id;
    })?;
    Ok(night)
}

#[tokio::test]
async fn confirming_an_import_requires_the_same_file_and_changes() -> TestResult {
    let source = Harness::new().await?;
    let target = Harness::new().await?;
    let file = source.root.path().join("profile.json");
    let mut video = source.manager.create_queue(QueueSettings::new("Video"))?;
    source.manager.export_settings(&file).await?;
    let first = target.manager.prepare_import(&file).await?;
    assert_eq!(first.preview().queues_added, ["Video"]);

    // A second export can change settings without changing the displayed queue names.
    video.settings.description = "Movies".into();
    source
        .manager
        .update_queue(video.id, video.settings.clone())?;
    source.manager.export_settings(&file).await?;
    let second = target.manager.prepare_import(&file).await?;
    assert_eq!(first.preview(), second.preview());
    assert!(target.manager.confirm_import(&file, &first).await.is_err());

    // The file is unchanged, but importing it would now overwrite a local queue.
    let local = target.manager.create_queue(QueueSettings::new("Video"))?;
    assert!(target.manager.confirm_import(&file, &second).await.is_err());
    assert_eq!(target.manager.list_queues()[1], local);
    let reviewed = target.manager.prepare_import(&file).await?;
    target.manager.confirm_import(&file, &reviewed).await?;
    assert_eq!(target.manager.list_queues()[1].settings, video.settings);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_and_queues_move_to_another_machine() -> TestResult {
    let here = Harness::new().await?;
    let night = set_up_first_machine(&here)?;

    let file = here.root.path().join("profile.json");
    here.manager.export_settings(&file).await.unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("{Downloads}/Stuff"), "{text}");
    assert!(text.contains("{Videos}/Clips"), "{text}");
    let home = here.folders.home.to_string_lossy().replace('\\', "\\\\");
    assert!(
        !text.contains(&home),
        "an absolute path leaked into the profile"
    );

    // A different user on a different machine.
    let there = Harness::new().await?;
    assert_ne!(there.folders.home, here.folders.home);
    let preview = there.manager.preview_import(&file).await.unwrap();
    let mut events = there.manager.subscribe();
    there.manager.import_settings(&file).await.unwrap();

    let settings = there.manager.get_settings();
    assert_eq!(
        settings.default_folder,
        PortablePath("{Downloads}/Stuff".into())
    );
    assert_eq!(settings.global_speed_limit, Some(2_000_000));
    assert!(settings.extension.ask_before_download);
    let queues = there.manager.list_queues();
    assert_eq!(queues.len(), 2);
    let imported = queues.iter().find(|q| q.settings.name == "Night").unwrap();
    assert_eq!(imported.settings, night.settings);
    assert_eq!(settings.extension.default_queue, imported.id);

    // New downloads land in this machine's folders.
    let movie = there
        .add_with("https://example.com/movie.mp4", |r| r.start = false)
        .await?;
    assert_eq!(
        std::path::Path::new(&movie.path),
        there.folders.videos.join("Clips").join("movie.mp4")
    );
    let other = there
        .add_with("https://example.com/notes.bin", |r| r.start = false)
        .await?;
    assert_eq!(
        std::path::Path::new(&other.path),
        there.folders.downloads.join("Stuff").join("notes.bin")
    );

    // The UI heard about both changes, and the preview told what they would be.
    let mut saw = (false, false);
    while let Ok(event) = events.try_recv() {
        match event {
            UiEvent::QueuesChanged(_) => saw.0 = true,
            UiEvent::SettingsChanged(_) => saw.1 = true,
            _ => {}
        }
    }
    assert_eq!(saw, (true, true));
    assert_eq!(
        (preview.queues_added.len(), preview.queues_updated.len()),
        (1, 1)
    );
    let default = &preview.folders[0];
    assert_eq!(default.setting, "Default folder");
    assert_eq!(default.used, PortablePath("{Downloads}/Stuff".into()));
    assert_eq!(
        std::path::Path::new(&default.resolved),
        there.folders.downloads.join("Stuff")
    );
    Ok(())
}

// A name the profile cannot express must not silently redirect a later import.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unrepresentable_folder_leaves_the_backup_untouched() -> TestResult {
    for (setting, leaf) in [
        ("Default folder", "Lecture 09:30"),
        ("Video folder", r"Artist\Album"),
        ("Night queue folder", r"Acts\Live"),
    ] {
        let h = Harness::new().await?;
        let existing = h.root.path().join("existing.json");
        let new = h.root.path().join("new.json");
        h.manager.export_settings(&existing).await?;
        let backup = std::fs::read(&existing)?;
        let directory = h.folders.downloads.join(leaf);
        std::fs::create_dir_all(&directory)?;
        let folder = absolute(&directory);
        match setting {
            "Default folder" => tune(&h.manager, |s| s.default_folder = folder)?,
            "Video folder" => tune(&h.manager, |s| {
                s.categories
                    .iter_mut()
                    .find(|r| r.category == Category::Video)
                    .unwrap()
                    .folder = folder;
            })?,
            _ => {
                h.manager.create_queue(QueueSettings {
                    folder: Setting::Own(folder),
                    ..QueueSettings::new("Night")
                })?;
            }
        }
        for destination in [&existing, &new] {
            let error = h
                .manager
                .export_settings(destination)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(setting), "{error}");
            assert!(!error.contains(h.folders.home.to_str().unwrap()), "{error}");
        }
        assert_eq!(std::fs::read(&existing)?, backup);
        assert!(!new.exists());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_profile_from_a_newer_version_is_refused() -> TestResult {
    let h = Harness::new().await?;
    let file = h.root.path().join("future.json");
    std::fs::write(&file, r#"{"format_version": 99, "settings": "who knows"}"#).unwrap();
    let before = h.manager.get_settings();
    let err = h.manager.import_settings(&file).await.unwrap_err();
    assert!(matches!(
        err,
        CoreError::Profile(SettingsFileError::TooNew { found: 99, .. })
    ));
    assert!(err.to_string().contains("newer version of Wirecatch"));
    assert_eq!(h.manager.get_settings(), before);
    assert_eq!(h.manager.list_queues().len(), 1);
    assert_eq!(h.manager.list_queues()[0].id, DEFAULT_QUEUE_ID);
    Ok(())
}

/// A profile refused after its queues were merged (here for its settings) uses
/// up no queue ids: the next queue made by hand gets the id it would have got
/// without the import.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_import_uses_up_no_queue_ids() -> TestResult {
    let here = Harness::new().await?;
    here.manager.create_queue(QueueSettings::new("Night"))?;
    let file = here.root.path().join("profile.json");
    here.manager.export_settings(&file).await.unwrap();
    let mut profile: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    profile["settings"]["connections_per_download"] = 0.into();
    std::fs::write(&file, profile.to_string()).unwrap();

    let there = Harness::new().await?;
    let first = there.manager.create_queue(QueueSettings::new("First"))?;
    let err = there.manager.import_settings(&file).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid(_)), "{err}");
    let second = there.manager.create_queue(QueueSettings::new("Second"))?;
    assert_eq!(second.id.0, first.id.0 + 1, "the refused import took an id");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_cannot_send_downloads_into_the_managers_data_folder() -> TestResult {
    let here = Harness::new().await?;
    let file = here.root.path().join("profile.json");
    here.manager.export_settings(&file).await.unwrap();
    let beside_programs = here
        .root
        .path()
        .join("data")
        .join("addons")
        .join("media")
        .join("ffmpeg");
    let mut profile: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    profile["settings"]["default_folder"] = beside_programs.to_string_lossy().as_ref().into();
    std::fs::write(&file, serde_json::to_vec(&profile).unwrap()).unwrap();

    let preview = here.manager.preview_import(&file).await.unwrap();

    let default = &preview.folders[0];
    assert_eq!(default.used, PortablePath("{Downloads}".into()));
    assert!(default.reason.is_some(), "{default:?}");
    Ok(())
}

/// The import is previewed before anything changes: folders as they would
/// resolve here (a startup folder refused and replaced, a folder outside the
/// person's own flagged), queues added and updated, add-ons to offer.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_import_is_previewed_without_changing_anything() -> TestResult {
    let here = Harness::new().await?;
    here.manager
        .create_queue(QueueSettings::new("Night"))
        .unwrap();
    let file = here.root.path().join("profile.json");
    here.manager.export_settings(&file).await.unwrap();
    let there = Harness::new().await?;
    let outside = there.root.path().join("elsewhere");
    let startup = if cfg!(windows) {
        "{Home}/AppData/Roaming/Microsoft/Windows/Start Menu/Programs/Startup"
    } else {
        "{Home}/.config/autostart"
    };
    let mut profile: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    profile["settings"]["default_folder"] = startup.into();
    profile["settings"]["categories"][0]["folder"] = outside.to_string_lossy().as_ref().into();
    profile["addons"] = serde_json::json!(["media"]);
    std::fs::write(&file, serde_json::to_vec(&profile).unwrap()).unwrap();

    let before = (there.manager.get_settings(), there.manager.list_queues());
    let mut events = there.manager.subscribe();
    let preview = there.manager.preview_import(&file).await.unwrap();
    assert_eq!(
        (there.manager.get_settings(), there.manager.list_queues()),
        before,
        "the preview changed something"
    );
    assert!(events.try_recv().is_err(), "the preview sent events");

    let default = &preview.folders[0];
    assert_eq!(default.requested, PortablePath(startup.into()));
    assert_eq!(default.used, PortablePath("{Downloads}".into()));
    assert!(
        default
            .reason
            .as_deref()
            .is_some_and(|r| r.contains("system or startup folder")),
        "{default:?}"
    );
    let video = &preview.folders[1];
    assert_eq!(video.setting, "Video folder");
    assert!(
        video.outside_user_folders && video.reason.is_none(),
        "{video:?}"
    );
    assert_eq!(std::path::Path::new(&video.resolved), outside);
    assert_eq!(preview.queues_added, vec!["Night".to_string()]);
    assert_eq!(preview.queues_updated.len(), 1);
    assert_eq!(preview.addons_to_offer, vec![AddonId::Media]);

    // Importing does what the preview said.
    there.manager.import_settings(&file).await.unwrap();
    let settings = there.manager.get_settings();
    assert_eq!(settings.default_folder, PortablePath("{Downloads}".into()));
    assert_eq!(
        settings.categories[0].folder,
        PortablePath(outside.to_string_lossy().into_owned())
    );
    assert_eq!(there.manager.list_queues().len(), 2);
    Ok(())
}
