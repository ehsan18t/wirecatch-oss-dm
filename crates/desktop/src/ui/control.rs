//! Dimensions for single-line form controls and their actions. Kit still owns the typography,
//! behavior and any nested targets, such as the step buttons of a number field.

use gpui_kit::{Rems, Styled, rems};

/// None keeps Kit's native sizes, including compact settings and the large page title.
/// For a uniform form height, use e.g. Some(rems(2.25)) or Some(rems(2.5)).
const FORM_HEIGHT: Option<Rems> = None;

// Kit centers button content vertically. Match that inset horizontally, allowing
// for the 1px border at the reference 16px rem. Keep a full line in text fields.
const FIELD_LINE: f32 = 20. / 16.;
const BUTTON_LINE: f32 = 18. / 16.;
const BORDER: f32 = 1. / 16.;

/// The box being sized, not the screen it appears on.
pub enum Control {
    Field,
    Button,
    BorderlessButton,
    Square,
    /// Only the outer height, so compound controls keep their own targets.
    Frame,
    /// A minimum for a field that can grow to multiple lines.
    Wrapping,
}

pub trait FormSized: Styled + Sized {
    fn form_size(self, control: Control) -> Self {
        let Some(height) = FORM_HEIGHT else {
            return self;
        };
        let inset = |line: f32, border: f32| rems((height.0 - line) / 2. - border);
        match control {
            Control::Field => self
                .h(height)
                .line_height(rems(FIELD_LINE))
                .p(inset(FIELD_LINE, BORDER)),
            Control::Button => self.h(height).px(inset(BUTTON_LINE, BORDER)),
            Control::BorderlessButton => self.h(height).px(inset(BUTTON_LINE, 0.)),
            Control::Square => self.size(height),
            Control::Frame => self.h(height),
            Control::Wrapping => self.min_h(height),
        }
    }
}

impl<T: Styled> FormSized for T {}
