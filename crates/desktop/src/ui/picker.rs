//! One searchable list, with Kit's single or multiple selection semantics. Only a single
//! select confirms a pick on Enter and restores the previous choice on Escape.

use gpui_kit::component::combobox::{Combobox, ComboboxEvent, ComboboxState};
use gpui_kit::component::searchable_list::{
    SearchableListDelegate as _, SearchableListItem, SearchableVec,
};
use gpui_kit::component::select::{Select, SelectEvent, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, AppContext as _, Context, Entity, SharedString, Subscription, Window};

use super::{Control, FormSized as _};

/// About one page of regular rows in Kit's default 20 rem menu.
const PLAIN_ROWS: usize = 10;

pub fn list_search(count: usize, prompt: &'static str) -> Option<&'static str> {
    (count > PLAIN_ROWS).then_some(prompt)
}

#[derive(Clone, PartialEq)]
pub struct Choice<T> {
    pub title: SharedString,
    pub value: T,
}

impl<T: Clone + PartialEq> SearchableListItem for Choice<T> {
    type Value = T;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &T {
        &self.value
    }
}

pub struct SearchSelect<S: 'static> {
    pub state: Entity<S>,
    search: Option<&'static str>,
}

pub type Single<I> = SearchSelect<SelectState<SearchableVec<I>>>;
pub type Multi<I> = SearchSelect<ComboboxState<SearchableVec<I>>>;

impl<I: SearchableListItem + 'static> Single<I> {
    pub fn single(
        items: Vec<I>,
        selected: Option<&I::Value>,
        search: Option<&'static str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let picked = selected.and_then(|value| items.position(value));
        let state = cx.new(|cx| {
            SelectState::new(items.into(), picked, window, cx).searchable(search.is_some())
        });
        Self { state, search }
    }

    pub fn field(&self, label: impl Into<SharedString>) -> Select<SearchableVec<I>> {
        Select::new(&self.state)
            .form_size(Control::Field)
            .accessibility_label(label)
            .when_some(self.search, |field, search| {
                field.search_placeholder(search).highlight_matches(true)
            })
    }

    pub fn replace(
        &self,
        items: Vec<I>,
        selected: Option<&I::Value>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.state.update(cx, |state, cx| {
            state.set_items(items.into(), window, cx);
            if let Some(value) = selected {
                state.set_selected_value(value, window, cx);
            } else {
                state.set_selected_index(None, window, cx);
            }
        });
    }

    pub fn on_confirm<V: 'static>(
        &self,
        cx: &mut Context<'_, V>,
        pick: impl Fn(&mut V, &I::Value, &mut Context<'_, V>) + 'static,
    ) -> Subscription {
        cx.subscribe(
            &self.state,
            move |view, _, event: &SelectEvent<SearchableVec<I>>, cx| {
                if let SelectEvent::Confirm(Some(value)) = event {
                    pick(view, value, cx);
                }
            },
        )
    }
}

impl<I: SearchableListItem + 'static> Multi<I> {
    pub fn multiple(
        items: Vec<I>,
        selected: &[I::Value],
        search: &'static str,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let picked = selected
            .iter()
            .filter_map(|value| items.position(value))
            .collect();
        let state = cx.new(|cx| {
            ComboboxState::new(items.into(), picked, window, cx)
                .multiple(true)
                .searchable(true)
        });
        Self {
            state,
            search: Some(search),
        }
    }

    pub fn field(&self) -> Combobox<SearchableVec<I>> {
        Combobox::new(&self.state)
            .form_size(Control::Field)
            .when_some(self.search, |field, search| {
                field.search_placeholder(search).highlight_matches(true)
            })
    }

    pub fn on_change<V: 'static>(
        &self,
        cx: &mut Context<'_, V>,
        pick: impl Fn(&mut V, &[I::Value], &mut Context<'_, V>) + 'static,
    ) -> Subscription {
        cx.subscribe(
            &self.state,
            move |view, _, event: &ComboboxEvent<SearchableVec<I>>, cx| {
                if let ComboboxEvent::Change(values) = event {
                    pick(view, values, cx);
                }
            },
        )
    }
}
