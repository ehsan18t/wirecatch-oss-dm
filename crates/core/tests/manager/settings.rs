//! Settings changed from several windows at once. A window used to send its whole copy of the settings, so a change made in another window that had not reached it yet was quietly undone.

use wirecatch_protocol::app::{
    AppSettingsPatch, MediaDefaultsPatch, OutputDefaultsPatch, Theme, Update,
};
use wirecatch_protocol::extension::ExtensionSettingsPatch;

use crate::common::{Harness, TestResult};

#[tokio::test]
async fn two_windows_changing_different_settings_keep_both() -> TestResult {
    let h = Harness::new().await?;
    let before = h.manager.get_settings();

    // Both windows start from the same copy; each changes one setting.
    h.manager
        .change_settings(AppSettingsPatch {
            theme: Some(Theme::Dark),
            ..AppSettingsPatch::default()
        })
        .unwrap();
    h.manager
        .change_settings(AppSettingsPatch {
            extension: Some(ExtensionSettingsPatch {
                ask_before_download: Some(!before.extension.ask_before_download),
                ..ExtensionSettingsPatch::default()
            }),
            ..AppSettingsPatch::default()
        })
        .unwrap();

    let after = h.manager.get_settings();
    assert_eq!(
        after.theme,
        Theme::Dark,
        "the first window's change survives the second"
    );
    assert_eq!(
        after.extension.ask_before_download,
        !before.extension.ask_before_download
    );
    assert_eq!(
        after.extension.capture_enabled, before.extension.capture_enabled,
        "the rest of the group is untouched"
    );
    Ok(())
}

// A setting that can be empty (no speed limit, the format's usual audio quality) must be able to
// go from empty to a value and back, which "leave unchanged" alone cannot say.
#[tokio::test]
async fn a_setting_that_can_be_empty_is_set_and_cleared() -> TestResult {
    let h = Harness::new().await?;
    let limit = |limit: Option<u64>| AppSettingsPatch {
        global_speed_limit: Update::Set(limit),
        ..AppSettingsPatch::default()
    };
    let kbps = |kbps: Option<u32>| AppSettingsPatch {
        media: Some(MediaDefaultsPatch {
            audio: Some(OutputDefaultsPatch {
                audio_kbps: Update::Set(kbps),
                ..OutputDefaultsPatch::default()
            }),
            ..MediaDefaultsPatch::default()
        }),
        ..AppSettingsPatch::default()
    };

    h.manager.change_settings(limit(Some(500_000))).unwrap();
    h.manager.change_settings(kbps(Some(192))).unwrap();
    let set = h.manager.get_settings();
    assert_eq!(set.global_speed_limit, Some(500_000));
    assert_eq!(set.media.audio.audio_kbps, Some(192));

    h.manager
        .change_settings(AppSettingsPatch::default())
        .unwrap();
    assert_eq!(
        h.manager.get_settings(),
        set,
        "an empty patch changes nothing"
    );

    h.manager.change_settings(limit(None)).unwrap();
    h.manager.change_settings(kbps(None)).unwrap();
    let cleared = h.manager.get_settings();
    assert_eq!(cleared.global_speed_limit, None);
    assert_eq!(cleared.media.audio.audio_kbps, None);
    Ok(())
}

#[tokio::test]
async fn editing_one_field_keeps_the_other_file_and_network_choices() -> TestResult {
    use wirecatch_core::SettingEdit;
    use wirecatch_protocol::app::{Category, PortablePath};

    let mut h = Harness::new().await?;
    let folder = PortablePath("{Downloads}/Films".into());
    h.manager.edit_setting(SettingEdit::FileExtensions(
        Category::Video,
        vec!["MOV".into()],
    ))?;
    h.manager
        .edit_setting(SettingEdit::FileFolder(Category::Video, folder.clone()))?;
    h.manager
        .edit_setting(SettingEdit::GlobalHosts(vec!["media.example".into()]))?;
    h.manager.edit_setting(SettingEdit::UseGlobalHosts(false))?;

    h.restart().await?;
    let saved = h.manager.get_settings();
    let video = saved
        .categories
        .iter()
        .find(|rule| rule.category == Category::Video)
        .unwrap();
    assert_eq!(video.extensions, ["mov"]);
    assert_eq!(video.folder, folder);
    assert_eq!(saved.proxy.exceptions.hosts, ["media.example"]);
    assert!(!saved.proxy.exceptions.use_hosts);
    Ok(())
}

#[tokio::test]
async fn a_refused_patch_changes_nothing() -> TestResult {
    let h = Harness::new().await?;
    let before = h.manager.get_settings();

    let refused = h.manager.change_settings(AppSettingsPatch {
        theme: Some(Theme::Dark),
        max_concurrent_downloads: Some(0),
        ..AppSettingsPatch::default()
    });

    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(h.manager.get_settings(), before);
    Ok(())
}

/// What another build saved and this one cannot read (an accent added later, a setting this build does not have) survives this build opening the settings: opening reads them, and only a change writes them back.
#[tokio::test]
async fn opening_keeps_settings_another_build_saved() -> TestResult {
    let mut h = Harness::new().await?;
    h.manager.shutdown().await;
    let db = h
        .root
        .path()
        .join("data")
        .join(wirecatch_store::DATABASE_FILE);
    let stored = |db: &std::path::Path| -> TestResult<serde_json::Value> {
        let conn = rusqlite::Connection::open(db)?;
        let json: String =
            conn.query_row("SELECT value FROM settings WHERE key = 'app'", [], |r| {
                r.get(0)
            })?;
        Ok(serde_json::from_str(&json)?)
    };
    let mut newer = stored(&db)?;
    newer["accent"] = "chartreuse".into();
    newer["from_a_newer_build"] = true.into();
    rusqlite::Connection::open(&db)?.execute(
        "UPDATE settings SET value = ?1 WHERE key = 'app'",
        [newer.to_string()],
    )?;

    h.restart().await?;
    assert_eq!(
        h.manager.get_settings().accent,
        wirecatch_protocol::app::Accent::Cyan
    );
    h.manager.shutdown().await;
    let after = stored(&db)?;
    assert_eq!(after["accent"], "chartreuse");
    assert_eq!(after["from_a_newer_build"], true);
    Ok(())
}

fn sites(list: impl IntoIterator<Item = String>) -> Vec<String> {
    list.into_iter().collect()
}

/// About 80,000 sites fit in one frame. Such a list is refused for its length before any site in it is read, and changes nothing: its first entry names no host, and the refusal is the one for the length. That it is refused without the manager's lock is held by `manager::tests::a_list_of_sites_too_long_is_refused_without_the_lock`.
#[tokio::test]
async fn a_frame_full_of_sites_is_refused_unread() -> TestResult {
    let h = Harness::new().await?;
    let before = h.manager.get_settings();
    let flood = || {
        let no_host = std::iter::once("exa mple.com".to_owned());
        Some(sites(
            no_host.chain((0..80_000).map(|i| format!("s{i}.example"))),
        ))
    };

    let replaced = h.manager.change_settings(AppSettingsPatch {
        extension: Some(ExtensionSettingsPatch {
            ignored_sites: flood(),
            ..ExtensionSettingsPatch::default()
        }),
        ..AppSettingsPatch::default()
    });
    let added = h.manager.change_settings(AppSettingsPatch {
        extension: Some(ExtensionSettingsPatch {
            add_ignored_sites: flood(),
            ..ExtensionSettingsPatch::default()
        }),
        ..AppSettingsPatch::default()
    });

    for refused in [replaced.unwrap_err(), added.unwrap_err()] {
        let refused = refused.to_string();
        assert!(refused.contains("at most 1000"), "{refused}");
    }
    assert_eq!(h.manager.get_settings(), before);
    Ok(())
}

/// A site that names no host is refused with the entry named, so the person sees which one; a blank entry is left out.
#[tokio::test]
async fn a_site_that_names_no_host_is_refused_by_name() -> TestResult {
    let h = Harness::new().await?;
    let before = h.manager.get_settings();

    let change = |patch| {
        h.manager.change_settings(AppSettingsPatch {
            extension: Some(patch),
            ..AppSettingsPatch::default()
        })
    };
    let refused = change(ExtensionSettingsPatch {
        add_ignored_sites: Some(sites(["a.example".into(), "exa mple.com".into()])),
        ..ExtensionSettingsPatch::default()
    })
    .unwrap_err()
    .to_string();
    assert!(refused.contains("\"exa mple.com\""), "{refused}");
    assert_eq!(h.manager.get_settings(), before);

    change(ExtensionSettingsPatch {
        add_ignored_sites: Some(sites(["A.example/".into(), " ".into()])),
        remove_ignored_sites: Some(sites(["not a site".into()])),
        ..ExtensionSettingsPatch::default()
    })
    .unwrap();
    assert_eq!(
        h.manager.get_settings().extension.ignored_sites,
        ["a.example"]
    );
    Ok(())
}

#[tokio::test]
async fn a_folder_setting_reads_as_its_real_path() -> TestResult {
    let h = Harness::new().await?;
    let settings = h.manager.get_settings();
    assert!(settings.default_folder.0.starts_with('{'));
    assert_eq!(
        h.manager.folder_here(&settings.default_folder)?,
        h.manager.default_folder()?
    );
    Ok(())
}
