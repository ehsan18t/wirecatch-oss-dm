//! Settings reflect the manager's saved value. Highlighting a row or refreshing the list never saves.

use gpui_kit::component::Sizable as _;
use gpui_kit::component::setting::{RenderOptions, SettingField, SettingItem};
use gpui_kit::{
    App, Axis, ElementId, Entity, Length, SharedString, Styled as _, Window, px, relative, rems,
};
use wirecatch_protocol::app::{AppSettings, AppSettingsPatch};

use crate::library::{Library, Revisions};
use crate::ui::picker::{Choice, SearchSelect, Single, list_search};

const PICKER_REMS: f32 = 15.;
pub(super) const LANGUAGE_WIDTH: f32 = 280.;

#[derive(Clone, Copy)]
pub(super) struct Pickers<'a> {
    pub library: &'a Entity<Library>,
    layout: Axis,
    pub subtitles: Axis,
}

impl<'a> Pickers<'a> {
    pub fn new(library: &'a Entity<Library>, window: &Window) -> Self {
        // Kit reserves up to 60% of the row for the description and never shrinks it.
        // Exclude the page and group padding, outline and gap before placing a picker beside it.
        let rem = window.rem_size();
        let pane = window.viewport_size().width - px(super::sidebar::WIDTH);
        let room = (pane - rem * 4. - px(2.)) * 0.4 - rem * 0.75;
        let layout = |width| {
            if room >= width {
                Axis::Horizontal
            } else {
                Axis::Vertical
            }
        };
        Self {
            library,
            layout: layout(rem * PICKER_REMS),
            // Leave room for either the language picker or the three subtitle options.
            subtitles: layout(px(LANGUAGE_WIDTH).max(rem * 16.)),
        }
    }
}

pub(super) fn named<T: Copy>(choices: &[(T, &'static str)]) -> Vec<Choice<T>> {
    choices
        .iter()
        .map(|&(value, title)| Choice {
            value,
            title: title.into(),
        })
        .collect()
}

pub(super) fn choice<T: Copy + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    pickers: Pickers<'_>,
    choices: &'static [(T, &'static str)],
    read: fn(&AppSettings) -> T,
    patch: fn(T) -> AppSettingsPatch,
) -> SettingItem {
    picker(
        id,
        title,
        pickers,
        None,
        move |library| Options::new(named(choices), library.settings.as_ref().map(read)),
        move |_, value, cx| super::change(patch(value), cx),
    )
}

#[derive(PartialEq)]
pub(super) struct Options<T> {
    pub items: Vec<Choice<T>>,
    pub saved: Option<T>,
    pub fallback: SharedString,
}

impl<T: PartialEq> Options<T> {
    pub fn new(items: Vec<Choice<T>>, saved: Option<T>) -> Self {
        let missing = saved
            .as_ref()
            .is_some_and(|value| !items.iter().any(|item| &item.value == value));
        let fallback = if missing { "Unavailable" } else { "" };
        Self {
            items,
            saved,
            fallback: fallback.into(),
        }
    }
}

struct Field<T: Copy + PartialEq + 'static> {
    picker: Single<Choice<T>>,
    options: Options<T>,
    revisions: Option<Revisions>,
}

// A locked field needs a fresh trigger so even an open list closes.
pub(super) fn state_key(id: &'static str, options: &RenderOptions) -> ElementId {
    (id, usize::from(options.is_disabled())).into()
}

pub(super) fn picker_width(options: &RenderOptions, width: impl Into<Length>) -> Length {
    match options.layout() {
        Axis::Horizontal => width.into(),
        Axis::Vertical => relative(1.).into(),
    }
}

pub(super) fn picker<T: Copy + PartialEq + 'static>(
    id: &'static str,
    title: &'static str,
    pickers: Pickers<'_>,
    search: Option<&'static str>,
    read: impl Fn(&Library) -> Options<T> + 'static,
    save: impl Fn(&Entity<Library>, T, &mut App) + Copy + 'static,
) -> SettingItem {
    let library = pickers.library.clone();
    let field = SettingField::render(move |options, window, cx| {
        let revisions = library.read(cx).revisions;
        let state = window.use_keyed_state(state_key(id, options), cx, |window, cx| {
            let source = read(library.read(cx));
            let search = search.and_then(|prompt| list_search(source.items.len(), prompt));
            let picker = SearchSelect::single(
                source.items.clone(),
                source.saved.as_ref(),
                search,
                window,
                cx,
            );
            let library = library.clone();
            picker
                .on_confirm(cx, move |field: &mut Field<T>, value, cx| {
                    save(&library, *value, cx);
                    // A refused save sends no new settings.
                    field.revisions = None;
                    cx.notify();
                })
                .detach();
            Field {
                picker,
                options: source,
                revisions: Some(revisions),
            }
        });
        if state.read(cx).revisions != Some(revisions) {
            let source = read(library.read(cx));
            state.update(cx, |field, cx| {
                // Replacing the list on an unrelated change would clear the person's search.
                if field.options != source || field.revisions.is_none() {
                    field
                        .picker
                        .replace(source.items.clone(), source.saved.as_ref(), window, cx);
                    field.options = source;
                }
                field.revisions = Some(revisions);
            });
        }
        let field = state.read(cx);
        field
            .picker
            .field(title)
            .placeholder(field.options.fallback.clone())
            .disabled(options.is_disabled())
            .with_size(options.size())
            .w(picker_width(options, rems(PICKER_REMS)))
    });
    SettingItem::new(title, field).id(id).layout(pickers.layout)
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::setting::SettingFieldType;
    use gpui_kit::{
        AppContext as _, Context, Global, InteractiveElement as _, IntoElement, ParentElement as _,
        Render, div, size,
    };

    use super::*;

    struct Picks(Vec<u8>);
    impl Global for Picks {}

    struct Settings {
        library: Entity<Library>,
        items: &'static [(u8, &'static str)],
        saved: u8,
        disabled: bool,
        layout: Axis,
    }

    impl Render for Settings {
        fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
            let (items, saved) = (self.items, self.saved);
            let item = picker(
                "destination",
                "Destination",
                Pickers::new(&self.library, window),
                None,
                move |_| Options::new(named(items), Some(saved)),
                |_, value, cx| cx.global_mut::<Picks>().0.push(value),
            );
            let SettingItem::Item { field, layout, .. } = item else {
                unreachable!()
            };
            let SettingFieldType::Element { element } = field.field_type() else {
                unreachable!()
            };
            self.layout = layout;
            let options = RenderOptions::new()
                .with_layout(layout)
                .with_disabled(self.disabled);
            div()
                .tab_group()
                .child(element.render_field(&options, window, cx))
        }
    }

    #[gpui_kit::test]
    fn a_setting_confirms_by_value_and_tracks_the_saved_list(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (view, cx) = cx.add_window_view(|_, cx| {
            cx.set_global(Picks(Vec::new()));
            Settings {
                library: cx.new(|_| Library::empty()),
                items: &[(1, "Same"), (2, "Same")],
                saved: 1,
                disabled: false,
                layout: Axis::Horizontal,
            }
        });
        // Just above Kit's stacking cutoff the description leaves too little room for the picker.
        cx.simulate_resize(size(px(737.), px(700.)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).layout, Axis::Vertical));
        cx.simulate_accessibility_activation();
        cx.update(Window::focus_next);
        cx.simulate_keystrokes("enter down escape");
        cx.simulate_keystrokes("enter down");
        cx.simulate_resize(size(px(1200.), px(700.)));
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(view.read(cx).layout, Axis::Horizontal));
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        // The manager refused the change. The next open must start on the saved value.
        cx.simulate_keystrokes("enter enter");
        cx.run_until_parked();
        cx.update(|_, cx| assert_eq!(cx.global::<Picks>().0, [2, 1]));

        view.update(cx, |view, cx| {
            view.items = &[(3, "New"), (4, "Another")];
            view.saved = 4;
            view.library
                .update(cx, |library, _| library.revisions.settings += 1);
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter up enter");
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.items = &[(3, "New")];
            view.library
                .update(cx, |library, _| library.revisions.queues += 1);
            cx.notify();
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let tree = window.debug_a11y_tree_json().expect("the settings screen");
            let tree: serde_json::Value = serde_json::from_str(&tree).unwrap();
            assert!(tree["nodes"].as_object().unwrap().values().any(|node| {
                node["aria"]["label"] == "Destination" && node["aria"]["value"] == "Unavailable"
            }));
        });
        cx.simulate_keystrokes("enter down");
        view.update(cx, |view, cx| {
            view.disabled = true;
            cx.notify();
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        cx.update(|_, cx| assert_eq!(cx.global::<Picks>().0, [2, 1, 3]));
    }
}
