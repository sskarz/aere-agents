// Added for Aere Agents.
//! Lists that the engine keeps for each project, as phones show them: its notes, and what its agents made. They are asked for only while
//! somebody looks, and then again for a project where something changed.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use loft_protocol::ProjectId;

/// After the engine couldn't say one.
pub(crate) const AGAIN_PAUSE: Duration = Duration::from_secs(5);

/// What came of one look: of each project its list, or `None` where the engine couldn't say it.
pub(crate) type Looked<T> = Vec<(ProjectId, Option<Vec<T>>)>;

pub(crate) struct Kept<T> {
    lists: BTreeMap<ProjectId, Arc<Vec<T>>>,
    /// Those to ask for.
    wanted: BTreeSet<ProjectId>,
    /// When.
    at: Option<Instant>,
    /// The number of the look that is under way, and what it is for.
    coming: Option<(u64, BTreeSet<ProjectId>)>,
    look: u64,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            lists: BTreeMap::new(),
            wanted: BTreeSet::new(),
            at: None,
            coming: None,
            look: 0,
        }
    }
}

impl<T> Kept<T> {
    /// Somebody looks at those of `all` projects, which are all there are.
    pub fn follow<'a>(&mut self, all: impl Iterator<Item = &'a ProjectId>, now: Instant) {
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
        let look = self.look;
        *self = Self {
            look,
            ..Self::default()
        };
    }

    /// Also one that is being asked for: the answer may be from before.
    pub fn is_different(&mut self, project: &ProjectId, at: Instant) {
        let is_coming = |(_, them): &(u64, BTreeSet<_>)| them.contains(project);
        if self.lists.contains_key(project) || self.coming.as_ref().is_some_and(is_coming) {
            self.wanted.insert(project.clone());
            self.at.get_or_insert(at);
        }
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

    /// Returns whether it was waited for.
    pub fn take(&mut self, look: u64, found: Looked<T>, now: Instant) -> bool {
        if self.coming.take_if(|(coming, _)| *coming == look).is_none() {
            return false;
        }
        for (project, list) in found {
            match list {
                Some(list) => self.put(project, list),
                None => {
                    self.wanted.insert(project);
                    self.at.get_or_insert(now + AGAIN_PAUSE);
                }
            }
        }
        true
    }

    pub fn put(&mut self, project: ProjectId, list: Vec<T>) {
        self.lists.insert(project, Arc::new(list));
    }

    pub fn of(&self, project: &ProjectId) -> Option<&Arc<Vec<T>>> {
        self.lists.get(project)
    }

    /// Whether the first look is over.
    pub fn is_known(&self) -> bool {
        !self.lists.is_empty() || self.coming.is_none() && self.wanted.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: &str) -> ProjectId {
        ProjectId(name.into())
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
        assert!(kept.take(
            look,
            vec![(a.clone(), Some(vec![1])), (b.clone(), None)],
            now
        ));
        assert!(kept.is_known());
        let (again, them) = kept.due(now).expect("a look");
        // The other one couldn't be said: it is asked for with it.
        assert_eq!(them, [a.clone(), b.clone()]);
        assert!(!kept.take(look, vec![(a.clone(), Some(vec![0]))], now));
        assert!(kept.take(
            again,
            vec![(a.clone(), Some(vec![2])), (b.clone(), None)],
            now
        ));
        assert_eq!(kept.of(&a).map(|list| &***list), Some(&[2][..]));
        assert!(kept.due(now).is_none());
        assert_eq!(kept.deadline(), Some(now + AGAIN_PAUSE));
        // It is no project any more.
        kept.follow([&a].into_iter(), now);
        assert!(kept.due(now + AGAIN_PAUSE).is_none());
        assert!(kept.deadline().is_none());
    }

    #[test]
    fn what_nobody_waits_for_is_let_go() {
        let now = Instant::now();
        let a = id("a");
        let mut kept = Kept::default();
        kept.is_different(&a, now);
        assert!(kept.deadline().is_none());
        kept.follow([&a].into_iter(), now);
        let (look, _) = kept.due(now).expect("a look");
        kept.let_go();
        kept.follow([&a].into_iter(), now);
        let (next, _) = kept.due(now).expect("another look");
        assert!(!kept.take(look, vec![(a.clone(), Some(vec![1]))], now));
        assert!(kept.of(&a).is_none());
        assert!(kept.take(next, vec![(a.clone(), Some(vec![2]))], now));
        kept.all_are_different(now);
        assert!(kept.due(now).is_some());
    }
}
