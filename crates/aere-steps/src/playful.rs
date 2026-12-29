//! What the pen writes while the agent thinks. Aere's own list, the same as in the Mac app and on the iPhone (`AgentPaneWorkingWords.swift`).

use std::collections::VecDeque;

/// So many of the last ones don't come again yet.
const RECENT: usize = 8;

const PHRASES: [&str; 54] = [
    "Inking…",
    "Sketching…",
    "Doodling…",
    "Scribbling…",
    "Penciling it in…",
    "Jotting it down…",
    "Dog-earing pages…",
    "Flipping pages…",
    "Sharpening pencils…",
    "Folding paper planes…",
    "Smoothing the paper…",
    "Blotting the ink…",
    "Underlining…",
    "Filling the margins…",
    "Connecting the dots…",
    "Drawing arrows…",
    "Making a list…",
    "Checking it twice…",
    "Leafing through…",
    "Cross-referencing…",
    "Annotating…",
    "Outlining…",
    "Drafting…",
    "Polishing…",
    "Tidying up…",
    "Untangling…",
    "Following the thread…",
    "Piecing it together…",
    "Musing…",
    "Chewing the pencil…",
    "Catching a thought…",
    "Chasing an idea…",
    "Gathering thoughts…",
    "Lining things up…",
    "Sorting the pile…",
    "Shuffling index cards…",
    "Pinning notes up…",
    "Taking flight…",
    "Gliding…",
    "Catching an updraft…",
    "Charting a course…",
    "Plotting the route…",
    "Reading the wind…",
    "Stirring the inkwell…",
    "Refilling the pen…",
    "Turning a new leaf…",
    "Squinting at it…",
    "Erasing gently…",
    "Rummaging…",
    "Thinking in ink…",
    "Sketching it out…",
    "Writing between the lines…",
    "Tracing the outline…",
    "Clipping it together…",
];

/// Picks the next playful words. It outlives a turn, so that the next one doesn't begin with the words the last one ended on.
#[derive(Debug, Clone, Default)]
pub struct Playful {
    recent: VecDeque<&'static str>,
}

impl Playful {
    /// `chance`: any number.
    pub fn next(&mut self, chance: u64) -> &'static str {
        let is_fresh = |words: &&&str| !self.recent.contains(*words);
        let fresh: Vec<&'static str> = PHRASES.iter().filter(is_fresh).copied().collect();
        // (Neighbouring numbers give words far apart.)
        let mixed = (chance ^ (chance >> 31)).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32;
        let next = fresh[mixed as usize % fresh.len()];
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(next);
        next
    }
}

#[test]
fn the_last_ones_do_not_come_again_and_every_one_comes() {
    let mut playful = Playful::default();
    let words: Vec<&str> = (0..5000)
        .map(|n| playful.next(1_700_000_000_000 + n * 4000))
        .collect();
    for nine in words.windows(RECENT + 1) {
        assert!(!nine[..RECENT].contains(&nine[RECENT]), "{nine:?}");
    }
    assert!(PHRASES.iter().all(|phrase| words.contains(phrase)));
    for chance in [0, 1, u64::MAX] {
        assert!(PHRASES.contains(&playful.next(chance)));
    }
}
