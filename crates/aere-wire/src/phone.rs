//! What a phone may not do: it can be in somebody else's hand. What lasts, and a mode in which an agent never asks, it may allow once it
//! warned its person. An app from before that has no such warning, so for it those modes stay at the host.

use crate::{PickOption, SKIP, START_ALL, UNDO};

pub const ONLY_ON_THE_HOST: &str =
    "That can only be allowed on the Mac itself. From here you can allow it once.";

/// Whether an option of what an agent asks may be pressed there. `kind`: ACP's. One it doesn't know may be anything.
pub fn phone_may_answer(kind: &str) -> bool {
    matches!(
        kind,
        "allow_once" | "allow_always" | "reject_once" | "reject_always"
    )
}

/// Every model and amount of thinking an agent offers, and the modes in which it asks. The others only when the person was warned
/// (`is_sure`).
pub fn phone_may_pick(value: &str, option: &PickOption, is_sure: bool) -> bool {
    let mut same = option
        .choices
        .iter()
        .filter(|choice| choice.value == value)
        .peekable();
    same.peek().is_some() && same.all(|choice| is_sure || choice.only_there != Some(true))
}

/// The same for a button on one of Aere's cards: no rule for a whole project, no tools it didn't have, nothing it doesn't know.
/// `None`: words were typed.
pub fn phone_may_press(action: Option<&str>) -> bool {
    let Some(action) = action else { return true };
    let numbered = action
        .strip_prefix("choice.")
        .or_else(|| action.strip_prefix("start."));
    matches!(
        action,
        "allowOnce" | "deny" | "decline" | UNDO | START_ALL | SKIP
    ) || numbered.is_some_and(|number| {
        (1..=4).contains(&number.len()) && number.bytes().all(|digit| digit.is_ascii_digit())
    })
}
