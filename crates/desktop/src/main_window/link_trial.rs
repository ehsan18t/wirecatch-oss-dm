//! Test a link (D72.5, D72.7): which queue the rules send a link to and why, a switched-off queue
//! that would have matched it included. The core matches, so this and the downloads never
//! disagree.

use std::rc::Rc;

use gpui_kit::component::button::Button;
use gpui_kit::component::dialog::Confirm;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, Task, Window, div,
};
use wirecatch_protocol::QueueId;
use wirecatch_protocol::rules::{DraftRules, LinkMatch, LinkTrial as Trial};
use wirecatch_shell::api;

use crate::backend::{Backend, said};
use crate::library::Library;
use crate::text;
use crate::ui::{Control, FormSized as _, Role, Sentence, Typed as _};

/// One queue's rules as its editor has them, tried in place of the saved ones, and that queue's
/// name as typed.
pub struct Draft {
    pub rules: DraftRules,
    pub name: String,
}

/// Reads the draft each time a link is tried.
pub type Drafted = Rc<dyn Fn(&App) -> Option<Draft>>;

/// What Test a link found: where the link goes and why, or why it could not be tried.
enum Answer {
    Lines(Vec<Sentence>),
    Problem(String),
}

pub struct LinkTrial {
    library: Entity<Library>,
    draft: Drafted,
    link: Entity<InputState>,
    answer: Option<Answer>,
    /// Dropping the waiter on an edit prevents a late reply replacing a newer answer.
    trying: Option<Task<()>>,
    queue_changes: Option<Subscription>,
    _typing: Subscription,
}

impl LinkTrial {
    pub fn new(
        library: Entity<Library>,
        draft: Drafted,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let link =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://example.com/file.zip"));
        let typing = cx.subscribe_in(
            &link,
            window,
            |trial: &mut Self, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => trial.forget(cx),
                InputEvent::PressEnter { .. } => trial.try_link(window, cx),
                InputEvent::Focus | InputEvent::Blur => {}
            },
        );
        Self {
            library,
            draft,
            link,
            answer: None,
            trying: None,
            queue_changes: None,
            _typing: typing,
        }
    }

    pub fn forget(&mut self, cx: &mut Context<'_, Self>) {
        if self.answer.is_some() || self.trying.is_some() {
            self.answer = None;
            self.trying = None;
            self.queue_changes = None;
            cx.notify();
        }
    }

    fn try_link(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let url = self.link.read(cx).value().trim().to_owned();
        if url.is_empty() || self.trying.is_some() {
            return;
        }
        let draft = (self.draft)(cx);
        let trial = Trial {
            url,
            draft: draft.as_ref().map(|draft| draft.rules.clone()),
        };
        // Another queue can win or lose the link while this page stays open.
        let revision = self.library.read(cx).revisions.queues;
        self.queue_changes = Some(cx.observe(&self.library, move |trial, library, cx| {
            if library.read(cx).revisions.queues != revision {
                trial.forget(cx);
            }
        }));
        let tried = Backend::run(
            cx,
            move |manager| async move { api::try_link(&manager, &trial) },
        );
        self.trying = Some(cx.spawn_in(window, async move |trial, cx| {
            let answer = said(tried.await);
            crate::closing::may_have_closed(trial.update(cx, |trial, cx| {
                let Some(found) = answer else {
                    trial.forget(cx);
                    return;
                };
                trial.trying = None;
                trial.answer = Some(match found {
                    Ok(found) => Answer::Lines(trial.lines(&found, draft.as_ref(), cx)),
                    Err(problem) => Answer::Problem(problem),
                });
                cx.notify();
            }));
        }));
        cx.notify();
    }

    /// Where the link goes and why, then the switched-off queue that would have matched it.
    fn lines(&self, found: &LinkMatch, draft: Option<&Draft>, cx: &App) -> Vec<Sentence> {
        let library = self.library.read(cx);
        let named = |said: Sentence, queue: Option<QueueId>| {
            if let Some(draft) = draft
                && (queue.is_none() || queue == draft.rules.queue)
            {
                return if draft.name.is_empty() {
                    said.text("This queue")
                } else {
                    said.queue(&draft.name)
                };
            }
            match queue.and_then(|id| library.queue(id)) {
                Some(queue) => said.queue(&queue.settings.name),
                None => said.text("A deleted queue"),
            }
        };
        let mut lines = vec![match &found.matched {
            Some(matched) => named(Sentence::new().text("Queue: "), matched.queue).text(&format!(
                ". Its rules match {}.",
                text::rule_phrase(&matched.rule)
            )),
            None => Sentence::new()
                .text("Queue: ")
                .queue(
                    library
                        .queues
                        .iter()
                        .find(|queue| queue.is_default)
                        .map_or("Main", |queue| queue.settings.name.as_str()),
                )
                .text(". No queue's rules match it."),
        }];
        if let Some(off) = &found.switched_off {
            lines.push(named(Sentence::new(), off.queue).text(&format!(
                " would match {}, but its rules are off.",
                text::rule_phrase(&off.rule)
            )));
        }
        lines
    }
}

impl Render for LinkTrial {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let danger = cx.theme().danger;
        let answer = match &self.answer {
            Some(Answer::Lines(lines)) => {
                v_flex()
                    .gap_0p5()
                    .children(lines.iter().enumerate().map(|(index, line)| {
                        div()
                            .text_role(
                                if index == 0 {
                                    Role::Body
                                } else {
                                    Role::Secondary
                                },
                                cx,
                            )
                            .child(line.clone())
                    }))
            }
            Some(Answer::Problem(problem)) => v_flex().child(
                div()
                    .text_role(Role::Body, cx)
                    .text_color(danger)
                    .child(problem.clone()),
            ),
            None => v_flex(),
        };
        v_flex()
            .w_full()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            // Enter tries the link; let through, a dialog's Confirm would save it.
                            .on_action(|_: &Confirm, _, _| {})
                            .child(
                                Input::new(&self.link)
                                    .form_size(Control::Field)
                                    .aria_label("Test a link"),
                            ),
                    )
                    .child(
                        Button::new("try-link")
                            .form_size(Control::Button)
                            .label("Test")
                            .loading(self.trying.is_some())
                            .disabled(self.link.read(cx).value().trim().is_empty())
                            .on_click(cx.listener(|trial, _, window, cx| {
                                trial.try_link(window, cx);
                            })),
                    ),
            )
            .child(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::main_window::queue_rules::RulesForm;
    use wirecatch_protocol::rules::{AddDownloads, QueueRules};

    #[gpui_kit::test]
    fn editing_the_name_or_an_unfinished_rule_clears_the_answer(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::component::init);
        let (form, cx) = cx.add_window_view(|window, cx| {
            let library = cx.new(|_| Library::empty());
            let field = cx.new(|cx| InputState::new(window, cx));
            let saved = AddDownloads::Auto(QueueRules {
                enabled: true,
                ..Default::default()
            });
            RulesForm::new(&library, None, field, &saved, window, cx)
        });
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let (trial, name, sites) = form.read_with(cx, |form, _| form.test_fields());
        let answer = |cx: &mut gpui_kit::VisualTestContext| {
            trial.update(cx, |trial, _| {
                trial.answer = Some(Answer::Problem("Try another link".to_owned()));
            });
        };
        answer(cx);
        name.update_in(cx, |name, window, cx| {
            name.replace_all("Cinema", window, cx);
        });
        cx.run_until_parked();
        assert!(trial.read_with(cx, |trial, _| trial.answer.is_none()));

        answer(cx);
        cx.update(|window, cx| crate::ui::tag_field::TagField::focus(&sites, window, cx));
        cx.simulate_input("example.com");
        cx.run_until_parked();
        assert!(trial.read_with(cx, |trial, _| trial.answer.is_none()));

        // Test can run before the field loses focus and turns the same site into a chip.
        answer(cx);
        cx.update(Window::blur);
        cx.run_until_parked();
        assert!(trial.read_with(cx, |trial, _| trial.answer.is_some()));
    }
}
