use serde_json::Value;
use wirecatch_product::PRODUCT_NAME;
use wirecatch_protocol::app::{
    AppSettings, AppSettingsPatch, MediaDefaultsPatch, OutputDefaultsPatch, OutputFormat, Update,
    VideoQuality,
};
use wirecatch_protocol::extension::ExtensionSettingsPatch;
use wirecatch_protocol::shell::OptionChange;

use super::ids;
use crate::error::{Result, SettingsError};

fn wrong_value(id: &str) -> SettingsError {
    SettingsError::Invalid(format!(
        "That value does not fit the setting \"{id}\". Update the extension or {PRODUCT_NAME} so both use the same version."
    ))
}

fn read<T: serde::de::DeserializeOwned>(id: &str, value: Value) -> Result<T> {
    serde_json::from_value(value).map_err(|_| wrong_value(id))
}

fn set_value(id: &str, change: OptionChange) -> Result<Value> {
    match change {
        OptionChange::Set(value) => Ok(value),
        OptionChange::Edit { .. } => Err(wrong_value(id)),
    }
}

fn video(patch: OutputDefaultsPatch) -> AppSettingsPatch {
    media(MediaDefaultsPatch {
        video: Some(patch),
        ..MediaDefaultsPatch::default()
    })
}

fn media(patch: MediaDefaultsPatch) -> AppSettingsPatch {
    AppSettingsPatch {
        media: Some(patch),
        ..AppSettingsPatch::default()
    }
}

fn extension(patch: ExtensionSettingsPatch) -> AppSettingsPatch {
    AppSettingsPatch {
        extension: Some(patch),
        ..AppSettingsPatch::default()
    }
}

fn quality_of(id: &str, value: Value) -> Result<VideoQuality> {
    match value {
        Value::String(word) if word == "best" => Ok(VideoQuality::Best),
        Value::String(word) if word == "audio_only" => Ok(VideoQuality::AudioOnly),
        Value::Number(height) => height
            .as_u64()
            .and_then(|h| u32::try_from(h).ok())
            .map(VideoQuality::Height)
            .ok_or_else(|| wrong_value(id)),
        _ => Err(wrong_value(id)),
    }
}

/// The settings patch one option's change stands for; checked afterwards like any change.
///
/// # Errors
///
/// [`SettingsError::Invalid`] if the option is unknown or the change does not fit it.
pub fn option_patch(
    settings: &AppSettings,
    id: &str,
    change: OptionChange,
) -> Result<AppSettingsPatch> {
    if id == ids::LANGUAGES {
        return languages_patch(settings, change);
    }
    let value = set_value(id, change)?;
    if let Some(patch) = extension_patch(id, value.clone())? {
        return Ok(extension(patch));
    }
    if let Some(patch) = download_patch(id, value.clone())? {
        return Ok(patch);
    }
    if let Some(patch) = media_patch(settings, id, value)? {
        return Ok(media(patch));
    }
    Err(SettingsError::Invalid(format!(
        "This version of {PRODUCT_NAME} has no setting \"{id}\". Update the extension or {PRODUCT_NAME} so both use the same version."
    )))
}

fn languages_patch(settings: &AppSettings, change: OptionChange) -> Result<AppSettingsPatch> {
    let id = ids::LANGUAGES;
    let mut languages = settings.media.video.subtitle_languages.clone();
    match change {
        OptionChange::Set(value) => languages = read(id, value)?,
        OptionChange::Edit { add, remove } => {
            let add: Vec<String> = read(id, Value::Array(add))?;
            let remove: Vec<String> = read(id, Value::Array(remove))?;
            for code in add {
                if !languages.contains(&code) {
                    languages.push(code);
                }
            }
            languages.retain(|code| !remove.contains(code));
        }
    }
    Ok(video(OutputDefaultsPatch {
        subtitle_languages: Some(languages),
        ..OutputDefaultsPatch::default()
    }))
}

/// The change for an option among the extension's own settings; `None` for another option.
fn extension_patch(id: &str, value: Value) -> Result<Option<ExtensionSettingsPatch>> {
    let none = ExtensionSettingsPatch::default;
    Ok(Some(match id {
        ids::CAPTURE => ExtensionSettingsPatch {
            capture_enabled: Some(read(id, value)?),
            ..none()
        },
        ids::ASK_BEFORE => ExtensionSettingsPatch {
            ask_before_download: Some(read(id, value)?),
            ..none()
        },
        ids::PRIVATE_WINDOWS => ExtensionSettingsPatch {
            private_windows: Some(read(id, value)?),
            ..none()
        },
        ids::MEDIA_BUTTON => ExtensionSettingsPatch {
            show_media_button: Some(read(id, value)?),
            ..none()
        },
        ids::QUEUE => ExtensionSettingsPatch {
            default_queue: Some(read(id, value)?),
            ..none()
        },
        _ => return Ok(None),
    }))
}

/// The change for the speed limit or the downloads at once; `None` for another option.
fn download_patch(id: &str, value: Value) -> Result<Option<AppSettingsPatch>> {
    Ok(Some(match id {
        ids::SPEED_LIMIT => {
            let limit: Option<u64> = read(id, value)?;
            if limit == Some(0) {
                return Err(wrong_value(id));
            }
            AppSettingsPatch {
                global_speed_limit: Update::Set(limit),
                ..AppSettingsPatch::default()
            }
        }
        ids::AT_ONCE => AppSettingsPatch {
            max_concurrent_downloads: Some(read(id, value)?),
            ..AppSettingsPatch::default()
        },
        _ => return Ok(None),
    }))
}

/// The change for an option about video and audio; `None` for another option.
fn media_patch(
    settings: &AppSettings,
    id: &str,
    value: Value,
) -> Result<Option<MediaDefaultsPatch>> {
    let none = MediaDefaultsPatch::default;
    let video = |patch| MediaDefaultsPatch {
        video: Some(patch),
        ..none()
    };
    let output = OutputDefaultsPatch::default;
    Ok(Some(match id {
        ids::ASK_EACH_VIDEO => MediaDefaultsPatch {
            ask_each_time: Some(read(id, value)?),
            ..none()
        },
        ids::QUALITY => MediaDefaultsPatch {
            quality: Some(quality_of(id, value)?),
            ..none()
        },
        ids::FALLBACK => MediaDefaultsPatch {
            fallback: Some(read(id, value)?),
            ..none()
        },
        ids::VIDEO_FORMAT => {
            let format: OutputFormat = read(id, value)?;
            if !format.saves_video() {
                return Err(wrong_value(id));
            }
            video(OutputDefaultsPatch {
                format: Some(format),
                ..output()
            })
        }
        ids::SUBTITLES => video(OutputDefaultsPatch {
            subtitles: Some(read(id, value)?),
            ..output()
        }),
        ids::AUTO_SUBTITLES => video(OutputDefaultsPatch {
            auto_subtitles: Some(read(id, value)?),
            ..output()
        }),
        ids::UNEMBEDDED => video(OutputDefaultsPatch {
            unembedded_subtitles: Some(read(id, value)?),
            ..output()
        }),
        ids::CHAPTERS => video(OutputDefaultsPatch {
            chapters: Some(read(id, value)?),
            ..output()
        }),
        ids::AUDIO_FORMAT | ids::AUDIO_KBPS => MediaDefaultsPatch {
            audio: Some(audio_patch(settings, id, value)?),
            ..none()
        },
        _ => return Ok(None),
    }))
}

/// A new audio format keeps the offered quality nearest the one chosen.
fn audio_patch(settings: &AppSettings, id: &str, value: Value) -> Result<OutputDefaultsPatch> {
    let audio = &settings.media.audio;
    if id == ids::AUDIO_FORMAT {
        let format: OutputFormat = read(id, value)?;
        if !format.saves_audio() {
            return Err(wrong_value(id));
        }
        return Ok(OutputDefaultsPatch {
            format: Some(format),
            audio_kbps: Update::Set(audio.audio_kbps.and_then(|kbps| format.nearest_kbps(kbps))),
            ..OutputDefaultsPatch::default()
        });
    }
    let kbps = match value {
        Value::String(word) if word == "usual" => None,
        value => Some(read::<u32>(id, value)?),
    };
    if kbps.is_some_and(|k| !audio.format.kbps_choices().contains(&k)) {
        return Err(wrong_value(id));
    }
    Ok(OutputDefaultsPatch {
        audio_kbps: Update::Set(kbps),
        ..OutputDefaultsPatch::default()
    })
}
