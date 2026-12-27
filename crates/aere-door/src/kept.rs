// Added for Aere Agents.
//! Lists that the engine keeps for each project, as phones show them: its notes, and what its agents made. They are asked for only while
//! somebody looks, and then again for a project where something changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use loft_protocol::ProjectId;

/// After the engine couldn't say one. Twice as long each time.
pub(crate) const AGAIN_PAUSE: Duration = Duration::from_secs(5);
const MAX_PAUSE: Duration = Duration::from_secs(600);
/// After a press put one here.
const SURE_PAUSE: Duration = Duration::from_millis(300);

/// What came of one look: of each project its list, or `None` where the engine couldn't say it.
pub(crate) type Looked<T> = Vec<(ProjectId, Option<Vec<T>>)>;

pub(crate) struct Kept<T> {
    is_followed: bool,
    lists: BTreeMap<ProjectId, Arc<Vec<T>>>,
    /// Those to ask for.
    wanted: BTreeSet<ProjectId>,
    /// When.
    at: Option<Instant>,
    /// The number of the look that is under way, and what of it is still wanted. There is never a second one.
    coming: Option<(u64, BTreeSet<ProjectId>)>,
    look: u64,
    has_looked: bool,
    /// How many looks in a row couldn't say all.
    failed: u32,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            is_followed: false,
            lists: BTreeMap::new(),
            wanted: BTreeSet::new(),
            at: None,
            coming: None,
            look: 0,
            has_looked: false,
            failed: 0,
        }
    }
}

impl<T> Kept<T> {
    /// Somebody looks at those of `all` projects, which are all there are.
    pub fn follow<'a>(&mut self, all: impl Iterator<Item = &'a ProjectId>, now: Instant) {
        self.is_followed = true;
        let all: BTreeSet<_> = all.collect();
        self.lists.retain(|project, _| all.contains(project));
        self.wanted.retain(|project| all.contains(project));
        for project in all {
            let is_coming = |(_, them): &(u64, BTreeSet<_>)| them.contains(project);
            if !self.lists.contains_key(project)
                && !self.coming.as_ref().is_some_and(is_coming)
                && self.wanted.insert(project.clone())
            {
                self.at = Some(now);
            }
        }
    }

    /// Nobody does. What is under way comes too late.
    pub fn let_go(&mut self) {
        *self = Self {
            look: self.look,
            coming: self.coming.take().map(|(look, _)| (look, BTreeSet::new())),
            ..Self::default()
        };
    }

    /// Also one that is being asked for: the answer may be from before.
    pub fn is_different(&mut self, project: &ProjectId, at: Instant) {
        let is_coming = |(_, them): &(u64, BTreeSet<_>)| them.contains(project);
        if self.lists.contains_key(project)
            || self.wanted.contains(project)
            || self.coming.as_ref().is_some_and(is_coming)
        {
            self.want(project.clone(), at);
        }
    }

    fn want(&mut self, project: ProjectId, at: Instant) {
        self.wanted.insert(project);
        self.at = Some(self.at.map_or(at, |sooner| sooner.min(at)));
    }

    pub fn all_are_different(&mut self, at: Instant) {
        let coming = self.coming.iter().flat_map(|(_, them)| them);
        let all: Vec<_> = self.lists.keys().chain(coming).cloned().collect();
        for project in all {
            self.is_different(&project, at);
        }
    }

    /// When there is something to ask for. While a look is under way that waits.
    pub fn deadline(&self) -> Option<Instant> {
        self.at.filter(|_| self.coming.is_none())
    }

    /// A look to begin now: its number, and the projects.
    pub fn due(&mut self, now: Instant) -> Option<(u64, Vec<ProjectId>)> {
        self.deadline().filter(|at| now >= *at)?;
        self.at = None;
        let them = std::mem::take(&mut self.wanted);
        if them.is_empty() {
            return None;
        }
        self.look += 1;
        self.coming = Some((self.look, them.clone()));
        Some((self.look, them.into_iter().collect()))
    }

    /// Returns whether it is the one that was under way.
    pub fn take(&mut self, look: u64, found: Looked<T>, now: Instant) -> bool {
        let Some((_, them)) = self.coming.take_if(|(coming, _)| *coming == look) else {
            return false;
        };
        let mut again = Vec::new();
        for (project, list) in found {
            if !them.contains(&project) {
                continue;
            }
            match list {
                Some(list) => {
                    self.lists.insert(project, Arc::new(list));
                }
                None => again.push(project),
            }
        }
        // Else nobody waited for any of it.
        self.has_looked |= !them.is_empty();
        if again.is_empty() {
            self.failed = 0;
            return true;
        }
        let pause = AGAIN_PAUSE * 2_u32.pow(self.failed.min(10));
        self.failed += 1;
        for project in again {
            self.want(project, now + pause.min(MAX_PAUSE));
        }
        true
    }

    /// As it was right after a press changed it. Something may have changed it since, so it is asked for once more. A look that is under
    /// way may be from before.
    pub fn put(&mut self, project: ProjectId, list: Vec<T>, now: Instant) {
        if !self.is_followed {
            return;
        }
        if let Some((_, them)) = &mut self.coming {
            them.remove(&project);
        }
        self.lists.insert(project.clone(), Arc::new(list));
        self.want(project, now + SURE_PAUSE);
    }

    pub fn of(&self, project: &ProjectId) -> Option<&Arc<Vec<T>>> {
        self.lists.get(project)
    }

    /// Whether the first look is over.
    pub fn is_known(&self) -> bool {
        self.has_looked || self.coming.is_none() && self.wanted.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> ProjectId {
        ProjectId(name.into())
    }

    fn of(kept: &Kept<u8>, project: &ProjectId) -> Option<u8> {
        kept.of(project).map(|list| list[0])
    }

    #[test]
    fn a_project_is_asked_for_once_and_again_when_it_changed() {
        let now = Instant::now();
        let (a, b) = (id("a"), id("b"));
        let mut kept = Kept::default();
        kept.follow([&a, &b].into_iter(), now);
        let (look, them) = kept.due(now).expect("a look");
        assert_eq!(them, [a.clone(), b.clone()]);
        kept.follow([&a, &b].into_iter(), now);
        assert!(kept.due(now).is_none());
        // It changed while it was asked for.
        kept.is_different(&a, now);
        assert!(kept.deadline().is_none() && !kept.is_known());
        let both = |list: u8| vec![(a.clone(), Some(vec![list])), (b.clone(), None)];
        assert!(kept.take(look, both(1), now));
        assert!(kept.is_known());
        let (again, them) = kept.due(now).expect("a look");
        // The other one couldn't be said: it is asked for with it.
        assert_eq!(them, [a.clone(), b.clone()]);
        assert!(!kept.take(look, both(0), now));
        assert!(kept.take(again, both(2), now));
        assert_eq!(of(&kept, &a), Some(2));
        assert!(kept.due(now).is_none());
        // It is no project any more.
        kept.follow([&a].into_iter(), now);
        assert!(kept.due(now + MAX_PAUSE).is_none());
        assert!(kept.deadline().is_none());
        kept.follow([&b].into_iter(), now);
        assert_eq!(of(&kept, &a), None);
    }

    #[test]
    fn one_that_cant_be_said_is_asked_for_less_and_less() {
        let mut now = Instant::now();
        let a = id("a");
        let mut kept = Kept::default();
        kept.follow([&a].into_iter(), now);
        let mut pauses = Vec::new();
        for _ in 0..9 {
            let (look, _) = kept.due(now).expect("a look");
            kept.take(look, vec![(a.clone(), None::<Vec<u8>>)], now);
            // Somebody waits to hear that there is nothing to hear.
            assert!(kept.is_known());
            let next = kept.deadline().expect("another");
            pauses.push((next - now).as_secs());
            now = next;
        }
        assert_eq!(pauses, [5, 10, 20, 40, 80, 160, 320, 600, 600]);
        // Something changed there: it may be mended.
        let (look, _) = kept.due(now).expect("a look");
        kept.take(look, vec![(a.clone(), None)], now);
        kept.is_different(&a, now);
        let (look, _) = kept.due(now).expect("a look");
        kept.take(look, vec![(a.clone(), Some(vec![1]))], now);
        kept.is_different(&a, now);
        let (look, _) = kept.due(now).expect("a look");
        kept.take(look, vec![(a.clone(), None)], now);
        assert_eq!(kept.deadline(), Some(now + AGAIN_PAUSE));
        assert_eq!(of(&kept, &a), Some(1));
    }

    #[test]
    fn what_a_press_put_there_isnt_undone_by_a_look_from_before() {
        let now = Instant::now();
        let a = id("a");
        let mut kept = Kept::default();
        kept.put(a.clone(), vec![0], now);
        assert_eq!(of(&kept, &a), None, "nobody looks");
        kept.follow([&a].into_iter(), now);
        let (look, _) = kept.due(now).expect("a look");
        kept.put(a.clone(), vec![2], now);
        assert!(kept.take(look, vec![(a.clone(), Some(vec![1]))], now));
        assert_eq!(of(&kept, &a), Some(2));
        // Nor does it stay when something came after it.
        let (_, them) = kept.due(now + SURE_PAUSE).expect("a look");
        assert_eq!(them, [a]);
    }

    #[test]
    fn what_nobody_waits_for_is_let_go_and_only_one_look_goes_on() {
        let now = Instant::now();
        let a = id("a");
        let mut kept = Kept::default();
        kept.is_different(&a, now);
        assert!(kept.deadline().is_none());
        kept.follow([&a].into_iter(), now);
        let (look, _) = kept.due(now).expect("a look");
        for _ in 0..3 {
            kept.let_go();
            kept.follow([&a].into_iter(), now);
            assert!(kept.due(now).is_none() && !kept.is_known());
        }
        assert!(kept.take(look, vec![(a.clone(), Some(vec![1]))], now));
        assert_eq!(of(&kept, &a), None);
        assert!(!kept.is_known());
        let (next, _) = kept.due(now).expect("another look");
        assert!(kept.take(next, vec![(a.clone(), Some(vec![2]))], now));
        assert_eq!(of(&kept, &a), Some(2));
        kept.all_are_different(now);
        assert!(kept.due(now).is_some());
    }
}
