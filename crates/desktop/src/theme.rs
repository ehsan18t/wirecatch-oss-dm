//! The look of every window: Wirecatch's light and dark colours (`assets/theme.json`), with the
//! accent the person chose laid over them (D85, D99).

use std::rc::Rc;

use gpui_kit::component::{Theme, ThemeMode, ThemeRegistry};
use gpui_kit::{
    App, Context, Entity, Global, Hsla, SharedString, Subscription, Window, WindowAppearance, rgb,
};
use wirecatch_protocol::app::{Accent, Theme as ThemeSetting};

use crate::library::{Library, SettingsChanged};

const THEMES: &str = include_str!("../assets/theme.json");
const LIGHT: &str = "Wirecatch Light";
const DARK: &str = "Wirecatch Dark";
const GRAPHITE: &str = "Graphite";
const EMBER: &str = "Ember";

/// Text on a filled accent: white on the light scheme's deep tones, near black on the dark
/// scheme's bright ones.
const ON_ACCENT_LIGHT: u32 = 0x00ff_ffff;
const ON_ACCENT_DARK: u32 = 0x000f_1216;

/// A destructive button: a deep red with white text in both schemes, where the dark scheme's pale
/// danger colour, made to read as text, would fill it in pastel.
const DANGER_FILL_LIGHT: u32 = 0x00b6_322d;
const DANGER_FILL_DARK: u32 = 0x00c9_372c;

/// Sharper than Segoe UI at small sizes; Windows 11 has it, older systems keep the system font.
const PREFERRED_FONT: &str = "Segoe UI Variable Text";

fn preferred_font(cx: &App) -> Option<SharedString> {
    cx.text_system()
        .all_font_names()
        .iter()
        .any(|name| name == PREFERRED_FONT)
        .then(|| PREFERRED_FONT.into())
}

/// Registers the schemes. Call once, after `gpui_kit::init`. Should `assets/theme.json` not
/// parse (its test catches that first), the windows keep gpui-kit's own colours.
pub fn init(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if let Err(e) = registry.load_themes_from_str(THEMES) {
        tracing::error!("could not read the colours: {e}");
    }
}

fn apply_scheme(accent: Accent, dark: bool, cx: &mut App) {
    let (day, night) = if accent == Accent::GraphiteEmber {
        (GRAPHITE, EMBER)
    } else {
        (LIGHT, DARK)
    };
    let themes = ThemeRegistry::global(cx).themes();
    if let (Some(day), Some(night)) = (themes.get(day), themes.get(night)) {
        let (day, night) = (Rc::clone(day), Rc::clone(night));
        // change reloads the chosen scheme even when the mode stays the same.
        let theme = Theme::global_mut(cx);
        theme.light_theme = day;
        theme.dark_theme = night;
    }
    Theme::change(
        if dark {
            ThemeMode::Dark
        } else {
            ThemeMode::Light
        },
        None,
        cx,
    );
}

/// The scheme and accent last applied, applied again when the system's scheme changes.
#[derive(Clone, Copy)]
struct Chosen {
    setting: ThemeSetting,
    accent: Accent,
}

impl Global for Chosen {}

/// Applies the person's scheme whenever the settings arrive or change, whichever windows are open.
pub fn follow(library: &Entity<Library>, cx: &mut App) {
    cx.subscribe(library, |library, _: &SettingsChanged, cx| {
        if let Some(settings) = &library.read(cx).settings {
            apply(settings.theme, settings.accent, cx);
        }
    })
    .detach();
}

/// Applies the scheme again when `window` sees the system's scheme change, for the setting that
/// follows it.
pub fn follow_system<V: 'static>(window: &mut Window, cx: &mut Context<'_, V>) -> Subscription {
    cx.observe_window_appearance(window, |_, _, cx| {
        if let Some(&Chosen { setting, accent }) = cx.try_global::<Chosen>() {
            apply(setting, accent, cx);
        }
    })
}

/// Shows every window in the scheme `setting` names (the system's for
/// [`ThemeSetting::System`]) with `accent`.
pub fn apply(setting: ThemeSetting, accent: Accent, cx: &mut App) {
    cx.set_global(Chosen { setting, accent });
    let dark = match setting {
        ThemeSetting::Light => false,
        ThemeSetting::Dark => true,
        ThemeSetting::System => matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        ),
    };
    apply_scheme(accent, dark, cx);
    wirecatch_shell::appearance::set_menu_scheme(dark);
    let (tone, on_tone) = accent_colors(accent, dark);
    let border = selection_border(accent, tone);
    let danger_fill: Hsla = rgb(if dark {
        DANGER_FILL_DARK
    } else {
        DANGER_FILL_LIGHT
    })
    .into();
    let font = preferred_font(cx);
    Theme::update(cx, |theme| {
        if let Some(font) = font {
            theme.font_family = font;
        }
        theme.primary = tone;
        theme.primary_hover = tone.opacity(0.9);
        theme.primary_active = tone.opacity(0.8);
        theme.primary_foreground = on_tone;
        theme.button_primary = tone;
        theme.button_primary_hover = tone.opacity(0.9);
        theme.button_primary_active = tone.opacity(0.8);
        theme.button_primary_foreground = on_tone;
        theme.button_danger = danger_fill;
        theme.button_danger_hover = danger_fill.opacity(0.9);
        theme.button_danger_active = danger_fill.opacity(0.8);
        theme.button_danger_foreground = rgb(ON_ACCENT_LIGHT).into();
        theme.ring = tone;
        theme.caret = tone;
        theme.link = tone;
        theme.link_hover = tone.opacity(0.85);
        theme.link_active = tone.opacity(0.75);
        theme.progress_bar = tone;
        theme.slider_bar = tone;
        theme.drag_border = tone;
        theme.drop_target = tone.opacity(0.16);
        theme.selection = tone.opacity(0.32);
        theme.list_active = tone.opacity(SELECTED_ROW_TINT);
        theme.list_active_border = border;
        theme.list_highlight_foreground = tone;
        theme.table_active = tone.opacity(SELECTED_ROW_TINT);
        theme.table_active_border = border;
        theme.sidebar_accent = tone.opacity(SIDEBAR_CURRENT_TINT);
        theme.sidebar_accent_foreground = tone;
        theme.sidebar_primary = tone;
        theme.sidebar_primary_foreground = on_tone;
    });
}

const MIN_CONTRAST: f32 = 4.5;
const LIGHTNESS_STEP: f32 = 0.005;
/// How strongly the accent tints a selected row.
const SELECTED_ROW_TINT: f32 = 0.14;
/// How strongly the accent tints the current item in the sidebar.
const SIDEBAR_CURRENT_TINT: f32 = 0.12;

/// Keep the selection stripe distinct from both the tinted row and its neighbour.
fn selection_border(accent: Accent, tone: Hsla) -> Hsla {
    tone.opacity(if accent == Accent::GraphiteEmber {
        0.7
    } else {
        0.6
    })
}

/// The accent in this scheme and the text that goes on it, each pair at 4.5:1 contrast or more.
/// The system accent takes the hue and saturation of the colour chosen in Windows, at Wirecatch's
/// own lightness or as near as keeps that contrast; without one it is Wirecatch's cyan.
pub fn accent_colors(accent: Accent, dark: bool) -> (Hsla, Hsla) {
    let (tone, on_tone) = fixed_colors(accent, dark);
    if accent != Accent::System {
        return (tone, on_tone);
    }
    let Some([red, green, blue]) = wirecatch_shell::appearance::system_accent() else {
        return (tone, on_tone);
    };
    let system: Hsla = gpui_kit::Rgba {
        r: f32::from(red) / 255.,
        g: f32::from(green) / 255.,
        b: f32::from(blue) / 255.,
        a: 1.,
    }
    .into();
    (system_tone(system, tone, on_tone), on_tone)
}

/// `system`'s hue and saturation at `tone`'s lightness, moved away from `on_tone` until text in
/// that colour reads on it: equal lightness is not equal contrast across hues.
fn system_tone(system: Hsla, tone: Hsla, on_tone: Hsla) -> Hsla {
    let step = if luminance(on_tone) > luminance(tone) {
        -LIGHTNESS_STEP
    } else {
        LIGHTNESS_STEP
    };
    let mut shade = Hsla {
        h: system.h,
        s: system.s,
        ..tone
    };
    while contrast(shade, on_tone) < MIN_CONTRAST && (0.0..=1.0).contains(&(shade.l + step)) {
        shade.l += step;
    }
    shade
}

/// WCAG relative luminance.
fn luminance(color: Hsla) -> f32 {
    let linear = |channel: f32| {
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    };
    let rgb = color.to_rgb();
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

/// WCAG contrast ratio.
fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// The accents Wirecatch has, the system's shown as cyan.
fn fixed_colors(accent: Accent, dark: bool) -> (Hsla, Hsla) {
    let (light_tone, dark_tone) = match accent {
        Accent::GraphiteEmber => (0x0029_2b33, 0x00ff_8d69),
        Accent::Cyan | Accent::System => (0x000b_7a6c, 0x004e_c9b0),
        Accent::Blue => (0x0035_71ba, 0x0092_c1fd),
        Accent::Indigo => (0x0065_68bd, 0x00b1_b7fd),
        Accent::Purple => (0x0086_5eb1, 0x00d0_aafc),
        Accent::Pink => (0x00ac_507c, 0x00f9_9dc6),
        Accent::Red => (0x00b4_514c, 0x00fd_a19a),
        Accent::Orange => (0x00ae_5724, 0x00fd_a578),
        Accent::Amber => (0x0098_6603, 0x00eb_b25f),
        Accent::Teal => (0x000a_7f6f, 0x0052_d7c1),
        Accent::Green => (0x0019_8044, 0x007f_d497),
    };
    if dark {
        (rgb(dark_tone).into(), rgb(ON_ACCENT_DARK).into())
    } else {
        (rgb(light_tone).into(), rgb(ON_ACCENT_LIGHT).into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::rgba;
    use wirecatch_protocol::app::ACCENTS;

    use crate::ui::queue_tile;

    #[test]
    fn every_system_colour_keeps_its_text_readable_in_both_schemes() {
        for dark in [false, true] {
            let (tone, on_tone) = fixed_colors(Accent::System, dark);
            for hue in 0..=72_u8 {
                let system = Hsla {
                    h: f32::from(hue) / 72.,
                    s: 1.,
                    l: 0.5,
                    a: 1.,
                };
                let shade = system_tone(system, tone, on_tone);
                assert!(
                    contrast(shade, on_tone) >= MIN_CONTRAST,
                    "hue {hue}, dark {dark}: {}",
                    contrast(shade, on_tone)
                );
                assert!((shade.h - system.h).abs() < f32::EPSILON);
            }
        }
    }

    /// Every accent a scheme can show: the fixed ones and the system's in each hue.
    fn every_accent(dark: bool) -> Vec<Hsla> {
        let (tone, on_tone) = fixed_colors(Accent::System, dark);
        let system = (0..=72_u8).map(|hue| {
            let system = Hsla {
                h: f32::from(hue) / 72.,
                s: 1.,
                l: 0.5,
                a: 1.,
            };
            system_tone(system, tone, on_tone)
        });
        ACCENTS
            .iter()
            .map(|accent| fixed_colors(*accent, dark).0)
            .chain(system)
            .collect()
    }

    #[test]
    fn muted_text_reads_on_rows_and_queue_tiles_in_both_schemes() {
        let file: serde_json::Value = serde_json::from_str(THEMES).unwrap();
        for scheme in file["themes"].as_array().unwrap() {
            let color = |name: &str| -> Hsla {
                let hex = &scheme["colors"][name].as_str().unwrap()[1..];
                let value = u32::from_str_radix(hex, 16).unwrap();
                if hex.len() == 8 {
                    rgba(value)
                } else {
                    rgb(value)
                }
                .into()
            };
            let (list, sidebar) = (color("list.background"), color("sidebar.background"));
            let muted = color("muted.foreground");
            let accents = every_accent(scheme["mode"] == "dark");
            let selected = accents
                .iter()
                .map(|tone| list.blend(tone.opacity(SELECTED_ROW_TINT)));
            let tiles: Vec<Hsla> = accents
                .iter()
                .map(|tone| queue_tile::tinted(sidebar, *tone))
                .collect();
            // Over the current queue's highlight or a hovered item, the tile looks the same.
            let hovered = sidebar.blend(color("list.hover.background"));
            for (tone, tile) in accents.iter().zip(&tiles) {
                let current = sidebar.blend(tone.opacity(SIDEBAR_CURRENT_TINT));
                for behind in [current, hovered] {
                    let shown = behind.blend(*tile);
                    assert!(
                        contrast(muted, shown) >= MIN_CONTRAST,
                        "{} tile over {behind:?}: {}",
                        scheme["name"],
                        contrast(muted, shown)
                    );
                }
            }
            let rows = [list, list.blend(color("list.hover.background"))]
                .into_iter()
                .chain(selected)
                .chain(tiles.iter().copied());
            for row in rows {
                let said = contrast(muted, row);
                assert!(
                    said >= MIN_CONTRAST,
                    "{} on {row:?}: {said}",
                    scheme["name"]
                );
            }
        }
    }

    #[gpui_kit::test]
    fn changing_accents_switches_surfaces_without_changing_mode(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::component::init(cx);
            init(cx);
            for dark in [false, true] {
                apply_scheme(Accent::Cyan, dark, cx);
                let classic = Theme::global(cx).background;
                apply_scheme(Accent::GraphiteEmber, dark, cx);
                let theme = Theme::global(cx);
                assert_eq!(theme.is_dark(), dark);
                assert_ne!(theme.background, classic);
                let (tone, label) = fixed_colors(Accent::GraphiteEmber, dark);
                assert!(contrast(tone, label) >= MIN_CONTRAST);
                let list = theme.colors.list;
                let selected = list.blend(tone.opacity(SELECTED_ROW_TINT));
                let stripe = selection_border(Accent::GraphiteEmber, tone);
                for behind in [list, selected] {
                    let edge = behind.blend(stripe);
                    assert!(contrast(edge, selected) >= 3.);
                    assert!(contrast(edge, list) >= 3.);
                }
                for ink in [
                    tone,
                    theme.muted_foreground,
                    theme.warning,
                    theme.danger,
                    theme.success,
                    theme.info,
                ] {
                    assert!(
                        contrast(ink, selected) >= MIN_CONTRAST,
                        "{ink:?} on {selected:?}"
                    );
                }
                apply_scheme(Accent::Cyan, dark, cx);
                assert_eq!(Theme::global(cx).background, classic);
            }
        });
    }

    #[test]
    fn both_pairs_of_schemes_parse() {
        let mut registry = ThemeRegistry::default();
        registry.load_themes_from_str(THEMES).unwrap();
        assert!(registry.themes().contains_key(LIGHT));
        assert!(registry.themes().contains_key(DARK));
        assert!(registry.themes().contains_key(GRAPHITE));
        assert!(registry.themes().contains_key(EMBER));
    }
}
