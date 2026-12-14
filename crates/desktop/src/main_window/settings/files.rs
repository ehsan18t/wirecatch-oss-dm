//! Saving files: the download folder, what a download does when its file is already there
//! (D88), and a folder for each type of file.

use gpui_kit::component::button::Button;
use gpui_kit::component::setting::{SettingField, SettingGroup, SettingItem, SettingPage};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, Size, StyleSized as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Axis, ElementId, Entity, InteractiveElement as _, IntoElement as _,
    ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    px,
};
use wirecatch_protocol::app::{
    AppSettingsPatch, Category, CategoryRule, PortablePath, WhenFileExists,
};

use super::{Pickers, SettingEdit, Typing, change, choice, current, edit, list_field};
use crate::backend::Backend;
use crate::library::Library;
use crate::ui::{Control, FormSized as _, PathText, Role, Typed as _, tooltip};
use crate::{files, text};

const WHEN_FILE_EXISTS: &[(WhenFileExists, &str)] = &[
    (WhenFileExists::Ask, "Ask me"),
    (WhenFileExists::Replace, "Replace the file"),
    (WhenFileExists::KeepExisting, "Keep the existing file"),
    (WhenFileExists::KeepBoth, "Keep both"),
];
/// The types with folders of their own; the rest go to the download folder.
const TYPES: [Category; 6] = [
    Category::Video,
    Category::Audio,
    Category::Archive,
    Category::Document,
    Category::Program,
    Category::Image,
];
const FOLDER_WIDTH: f32 = 220.;
/// Wrap the folder and Change together before the editor gets narrower than its placeholder.
const EXTENSIONS_WIDTH: f32 = 160.;

pub(super) fn page(pickers: Pickers<'_>) -> SettingPage {
    SettingPage::new(super::Page::Files.title())
        .resettable(false)
        .groups([where_files_go(pickers)])
}

fn where_files_go(pickers: Pickers<'_>) -> SettingGroup {
    let library = pickers.library;
    let folder = {
        let library = library.clone();
        SettingField::render(move |options, _, cx| download_folder(&library, options.size(), cx))
    };
    let types = {
        let library = library.clone();
        SettingField::render(move |_, window, cx| folders_by_type(&library, window, cx))
    };
    SettingGroup::new()
        .title("Where files go")
        .item(
            SettingItem::new("Download folder", folder)
                .layout(Axis::Vertical)
                .description("Used when no file type rule below matches.")
                .keywords(["location", "directory", "path", "save", "destination"]),
        )
        .item(
            choice(
                "file-exists",
                "If the file is already in the folder",
                pickers,
                WHEN_FILE_EXISTS,
                |s| s.when_file_exists,
                |when| AppSettingsPatch {
                    when_file_exists: Some(when),
                    ..AppSettingsPatch::default()
                },
            )
            .description("A file counts as already there when it has the same name and size, and came from the same link. A file that only shares the name is always saved under a new name.")
            .keywords(["duplicate", "exists", "overwrite", "replace", "skip", "rename", "keep both", "ask"]),
        )
        .item(
            SettingItem::new("Folders by file type", types)
                .layout(Axis::Vertical)
                .description("Files are saved to these folders based on their extension.")
                .keywords(["categories", "video", "music", "archive", "documents", "programs", "images", "extensions"]),
        )
}

/// The real path of a folder setting, which may hold a placeholder such as `{Downloads}`, once the manager has opened.
fn shown_folder(folder: &PortablePath, cx: &App) -> String {
    Backend::now(cx)
        .0
        .and_then(|manager| manager.folder_here(folder).ok())
        .map_or_else(
            || text::folder(&folder.0),
            |path| path.display().to_string(),
        )
}

fn download_folder(library: &Entity<Library>, size: Size, cx: &App) -> AnyElement {
    let folder = current(
        library,
        cx,
        |s| shown_folder(&s.default_folder, cx),
        String::new(),
    );
    let theme = cx.theme();
    h_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .id("download-folder")
                .flex_1()
                .min_w_0()
                .px_2()
                .input_h(size)
                .form_size(Control::Field)
                .border_1()
                .border_color(theme.border)
                .rounded(theme.radius)
                .text_role(Role::Body, cx)
                .tooltip(tooltip::plain(folder.clone()))
                .child(PathText::new(folder)),
        )
        .child(
            Button::new("change-download-folder")
                .form_size(Control::Button)
                .with_size(size)
                .outline()
                .label("Change")
                .on_click(|_, _, cx| {
                    let picked = files::choose_folder(cx);
                    cx.spawn(async move |cx| {
                        if let Some(folder) = picked.await {
                            cx.update(|cx| {
                                change(
                                    AppSettingsPatch {
                                        default_folder: Some(PortablePath(folder)),
                                        ..AppSettingsPatch::default()
                                    },
                                    cx,
                                );
                            });
                        }
                    })
                    .detach();
                }),
        )
        .into_any_element()
}

/// The real path of a type folder, which may lie in the download folder (D270).
fn shown_type_folder(rule: &CategoryRule, cx: &App) -> String {
    Backend::now(cx)
        .0
        .and_then(|manager| manager.type_folder(rule.category).ok())
        .map_or_else(
            || text::folder(&rule.folder.0),
            |path| path.display().to_string(),
        )
}

/// Where a type of file goes.
fn type_folder_path(index: usize, rule: Option<&CategoryRule>, cx: &App) -> AnyElement {
    let folder = rule.map_or_else(
        || "Download folder".to_owned(),
        |rule| shown_type_folder(rule, cx),
    );
    let tone = if rule.is_some() {
        Role::Body
    } else {
        Role::Meta
    };
    div()
        .id(ElementId::NamedInteger(
            "type-folder-path".into(),
            index as u64,
        ))
        .w(px(FOLDER_WIDTH))
        .text_role(tone, cx)
        .tooltip(tooltip::plain(folder.clone()))
        .child(PathText::new(folder))
        .into_any_element()
}

/// Each type of file with its extensions and its folder.
fn folders_by_type(library: &Entity<Library>, window: &mut Window, cx: &mut App) -> AnyElement {
    let rules = current(library, cx, |s| s.categories.clone(), Vec::new());
    let (border, radius) = (cx.theme().border, cx.theme().radius);
    let rows: Vec<AnyElement> = TYPES
        .iter()
        .enumerate()
        .map(|(index, &category)| {
            let rule = rules.iter().find(|rule| rule.category == category);
            let extensions = rule.map_or_default(|rule| rule.extensions.clone());
            let label = text::category_label(category);
            let field = list_field(
                SharedString::from(format!("extensions-{index}")),
                &extensions,
                Typing::Extensions,
                "Add extensions",
                move |extensions, cx| {
                    edit(SettingEdit::FileExtensions(category, extensions), cx);
                },
                window,
                cx,
            )
            .aria_label(format!("File extensions: {label}"));
            let destination = h_flex()
                .ml_auto()
                .gap_3()
                .debug_selector(move || format!("destination-{index}"))
                .child(type_folder_path(index, rule, cx))
                .child(
                    Button::new(ElementId::NamedInteger("type-folder".into(), index as u64))
                        .form_size(Control::Button)
                        .small()
                        .outline()
                        .label("Change")
                        .on_click(move |_, _, cx| {
                            let picked = files::choose_folder(cx);
                            cx.spawn(async move |cx| {
                                if let Some(folder) = picked.await {
                                    cx.update(|cx| {
                                        edit(
                                            SettingEdit::FileFolder(category, PortablePath(folder)),
                                            cx,
                                        );
                                    });
                                }
                            })
                            .detach();
                        }),
                );
            h_flex()
                .px_3()
                .py_2()
                .flex_wrap()
                .gap_x_3()
                .gap_y_2()
                .when(index > 0, |row| row.border_t_1().border_color(border))
                .child(
                    div()
                        .w(px(132.))
                        .flex_shrink_0()
                        .text_role(Role::Strong, cx)
                        .child(label),
                )
                .child(
                    div()
                        .flex_basis(px(EXTENSIONS_WIDTH))
                        .flex_grow(1.)
                        .min_w_0()
                        .debug_selector(move || format!("extensions-{index}"))
                        .child(field),
                )
                .child(destination)
                .into_any_element()
        })
        .collect();
    v_flex()
        .w_full()
        .rounded(radius)
        .border_1()
        .border_color(border)
        .children(rows)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use gpui_kit::{AppContext as _, Context, IntoElement, Render, size};

    use super::*;

    #[gpui_kit::test]
    fn file_types_keep_room_for_extensions_in_a_narrow_window(cx: &mut gpui_kit::TestAppContext) {
        struct Folders(Entity<Library>);
        impl Render for Folders {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                folders_by_type(&self.0, window, cx)
            }
        }
        cx.update(gpui_kit::component::init);
        let (_, cx) = cx.add_window_view(|_, cx| Folders(cx.new(|_| Library::empty())));
        // The file types panel inside the narrowest Settings window.
        cx.simulate_resize(size(px(398.), px(700.)));
        cx.run_until_parked();
        let field = cx.debug_bounds("extensions-0").unwrap();
        let folder = cx.debug_bounds("destination-0").unwrap();
        assert!(field.size.width >= px(EXTENSIONS_WIDTH));
        assert!(field.bottom() <= folder.top());
        assert!(folder.right() <= field.right());

        cx.simulate_resize(size(px(900.), px(700.)));
        cx.run_until_parked();
        let wide = cx.debug_bounds("extensions-0").unwrap();
        let beside = cx.debug_bounds("destination-0").unwrap();
        assert!(wide.size.width > field.size.width);
        assert!(wide.right() <= beside.left());
        assert!(beside.top() < wide.bottom());
    }
}
