//! What a phone may not do: it can be in somebody else's hand.

use crate::PickOption;

pub const ONLY_ON_THE_HOST: &str = "That can only be allowed on the Mac itself. From here you can allow it once.";

/// Whether an option of what an agent asks may be pressed there. `kind`: ACP's. An allow it doesn't know may be one that lasts.
pub fn phone_may_answer(kind: &str) -> bool {
    matches!(kind, "allow_once" | "reject_once" | "reject_always")
}

/// Every model and amount of thinking an agent offers, and the modes in which it asks. In others nobody would.
pub fn phone_may_pick(value: &str, option: &PickOption) -> bool {
    option.choices.iter().any(|choice| choice.value == value && choice.only_there != Some(true))
}

/// The same for a button on one of Aere's cards: no rule for a whole project, no tools it didn't have.
pub fn phone_may_press(action: Option<&str>) -> bool {
    !matches!(action, Some("allowAlways" | "use"))
}
