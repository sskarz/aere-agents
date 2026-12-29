// Changed for Aere Agents: new here.
//! What stands on the window's left side and in which order: pinned chats, projects with how much waits in them, and every chat outside
//! projects, last used first. Worked out from plain values; `sidebar.rs` draws it.

use loft_protocol::{Project, ProjectId, Thread, ThreadId, ThreadStatus};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// A chat's row: how deep it is moved in, and what is under it.
pub(super) struct Row<'a> {
    pub thread: &'a Thread,
    pub depth: usize,
    pub under: Option<Under>,
}

/// The chats that came from this one and stand under it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Under {
    pub folded: bool,
    pub count: usize,
}

pub(super) struct OfProject<'a> {
    pub project: &'a Project,
    /// How much in it waits for the person.
    pub needs: usize,
    /// The chat with the focus is one of its.
    pub is_open: bool,
    /// Its threads a search found.
    pub found: Vec<Row<'a>>,
}

#[derive(Default)]
pub(super) struct Lists<'a> {
    pub pinned: Vec<Row<'a>>,
    pub projects: Vec<OfProject<'a>>,
    pub chats: Vec<Row<'a>>,
}

/// What the lists are made from.
pub(super) struct Look<'a, 'b> {
    pub projects: &'a [Project],
    pub threads: &'a [Thread],
    /// What the chats outside projects are filed under: no projects of the person's.
    pub plain: &'b [ProjectId],
    pub pinned_projects: &'b [ProjectId],
    pub pinned_threads: &'b [ThreadId],
    pub folded: &'b HashSet<ThreadId>,
    pub selected: Option<&'b ThreadId>,
    /// Whether this chat has begun in some way.
    pub is_listed: &'b dyn Fn(&Thread) -> bool,
    /// While the person searches: whether this project's name is found, or this thread in the project of that name.
    pub finds: Option<Finds<'b>>,
}

#[derive(Clone, Copy)]
pub(super) struct Finds<'a> {
    pub name: &'a dyn Fn(&str) -> bool,
    pub thread: &'a dyn Fn(&Thread, &str) -> bool,
}

impl<'a> Look<'a, '_> {
    pub fn lists(&self) -> Lists<'a> {
        let is_plain = |p: &Project| self.plain.contains(&p.id);
        // What was put away is only found.
        let is_away = |p: &Project| p.is_archived && self.finds.is_none();
        let away: HashSet<&ProjectId> = (self.projects.iter())
            .filter(|p| is_away(p))
            .map(|p| &p.id)
            .collect();
        let own: Vec<&Project> = (self.projects.iter())
            .filter(|p| !is_plain(p) && !is_away(p))
            .collect();
        let place: HashMap<&ProjectId, usize> =
            own.iter().enumerate().map(|(at, p)| (&p.id, at)).collect();
        let mut projects: Vec<_> = (own.into_iter())
            .map(|project| OfProject {
                project,
                needs: 0,
                is_open: false,
                found: vec![],
            })
            .collect();
        let pinned: HashSet<&ThreadId> = self.pinned_threads.iter().collect();
        let (mut top, mut chats) = (vec![], vec![]);
        let mut found: Vec<Vec<&Thread>> = projects.iter().map(|_| vec![]).collect();
        for thread in self.threads {
            let project = place.get(&thread.project_id).copied();
            if let Some(at) = project {
                projects[at].needs += usize::from(needs_the_person(thread, false));
                projects[at].is_open |= self.selected == Some(&thread.id);
            }
            let name = project.map_or("", |at| projects[at].project.name.as_str());
            let is_wanted = match self.finds {
                Some(finds) => (finds.thread)(thread, name),
                // What is closed is out of sight, and a project's threads are on its page.
                None => thread.status != ThreadStatus::Archived,
            };
            if !is_wanted || away.contains(&thread.project_id) || !(self.is_listed)(thread) {
                continue;
            }
            if pinned.contains(&thread.id)
                && !thread.is_coordinator()
                && thread.status != ThreadStatus::Archived
            {
                top.push(thread);
            } else if let Some(at) = project {
                if self.finds.is_some() {
                    found[at].push(thread);
                }
            } else {
                chats.push(thread);
            }
        }
        // What came from a pinned chat stands under it.
        let from: HashSet<&ThreadId> = top.iter().map(|t| &t.id).collect();
        let (under, chats) = take_under(&from, chats);
        top.extend(under);
        top.sort_by_key(|t| self.pinned_threads.iter().position(|id| id == &t.id));

        if let Some(finds) = self.finds {
            let mut found = found.into_iter();
            projects.retain_mut(|of| {
                let threads = found.next().unwrap_or_default();
                let is_found = !threads.is_empty() || (finds.name)(&of.project.name);
                of.found = in_order(nest(threads, self.folded));
                is_found
            });
        }
        // Pinned projects first, in their order; then the rest as they were.
        let pin = |id: &ProjectId| self.pinned_projects.iter().position(|p| p == id);
        projects.sort_by_key(|of| pin(&of.project.id).unwrap_or(usize::MAX));
        Lists {
            pinned: nest(top, self.folded).into_iter().flatten().collect(),
            projects,
            chats: in_order(nest(chats, self.folded)),
        }
    }
}

impl Lists<'_> {
    /// Every chat's row, as they stand one under the other.
    pub fn order(&self) -> impl Iterator<Item = &ThreadId> {
        let found = self.projects.iter().flat_map(|of| &of.found);
        let rows = self.pinned.iter().chain(found).chain(&self.chats);
        rows.map(|row| &row.thread.id)
    }
}

/// Whether `thread` waits for the person, as the lists, Cue at their foot and his button count it: it asks something, or it is a project's
/// thread that failed. (That a chat outside projects or a project's own chat failed is said where it is.)
pub(super) fn needs_the_person(thread: &Thread, is_plain: bool) -> bool {
    match thread.status {
        ThreadStatus::Error => !is_plain && !thread.is_coordinator() && !thread.is_resolved(),
        _ => thread.needs_person(),
    }
}

fn parent(thread: &Thread) -> Option<&ThreadId> {
    let parent = thread.parent.as_ref().filter(|p| !p.detached)?;
    Some(&parent.thread_id)
}

/// Those of `threads` that came from one of `from`, at whatever distance, and the others.
fn take_under<'a>(
    from: &HashSet<&ThreadId>,
    threads: Vec<&'a Thread>,
) -> (Vec<&'a Thread>, Vec<&'a Thread>) {
    if from.is_empty() {
        return (vec![], threads);
    }
    let parents: HashMap<&ThreadId, &ThreadId> = (threads.iter())
        .filter_map(|t| Some((&t.id, parent(t)?)))
        .collect();
    let is_under = |thread: &Thread| {
        let mut at = &thread.id;
        // (A ring of them would never end.)
        for _ in 0..=parents.len() {
            let Some(up) = parents.get(at) else {
                return false;
            };
            if from.contains(*up) {
                return true;
            }
            at = up;
        }
        false
    };
    let under: HashSet<&ThreadId> = (threads.iter())
        .filter(|t| is_under(t))
        .map(|t| &t.id)
        .collect();
    threads.into_iter().partition(|t| under.contains(&t.id))
}

/// The threads under those they came from: a family for each that came from none here. What is under a folded one is left out.
fn nest<'a>(threads: Vec<&'a Thread>, folded: &HashSet<ThreadId>) -> Vec<Vec<Row<'a>>> {
    let place: HashMap<&ThreadId, usize> = threads
        .iter()
        .enumerate()
        .map(|(at, t)| (&t.id, at))
        .collect();
    let above: Vec<Option<usize>> = (threads.iter())
        .map(|t| parent(t).and_then(|id| place.get(id).copied()))
        .collect();
    let mut below: Vec<Vec<usize>> = vec![vec![]; threads.len()];
    for (at, above) in above.iter().enumerate() {
        if let Some(above) = above {
            below[*above].push(at);
        }
    }
    let mut done = vec![false; threads.len()];
    let mut families = Vec::with_capacity(threads.len());
    let roots = (0..threads.len()).filter(|at| above[*at].is_none());
    // (Those left over came from each other, in a ring: each stands somewhere all the same.)
    for root in roots.chain(0..threads.len()) {
        if done[root] {
            continue;
        }
        // One after the other, each before what is under it.
        let (mut order, mut next) = (vec![], vec![(root, 0)]);
        while let Some((at, depth)) = next.pop() {
            if std::mem::replace(&mut done[at], true) {
                continue;
            }
            order.push((at, depth));
            next.extend(below[at].iter().rev().map(|child| (*child, depth + 1)));
        }
        let mut family = Vec::with_capacity(order.len());
        let mut hidden_below = usize::MAX;
        for (ix, (at, depth)) in order.iter().enumerate() {
            if *depth > hidden_below {
                continue;
            }
            hidden_below = usize::MAX;
            let after = &order[ix + 1..];
            let count = match below[*at].is_empty() {
                true => 0,
                false => after.iter().take_while(|(_, d)| d > depth).count(),
            };
            let is_folded = count > 0 && folded.contains(&threads[*at].id);
            if is_folded {
                hidden_below = *depth;
            }
            family.push(Row {
                thread: threads[*at],
                depth: *depth,
                under: (count > 0).then_some(Under {
                    folded: is_folded,
                    count,
                }),
            });
        }
        families.push(family);
    }
    families
}

/// What isn't sent yet first; then the family used last.
fn in_order(mut families: Vec<Vec<Row<'_>>>) -> Vec<Row<'_>> {
    families.sort_by_cached_key(|family| {
        let root = family[0].thread;
        let is_begun = root.is_started() || root.parent.is_some();
        let used = family.iter().map(|row| row.thread.last_used_ms()).max();
        (is_begun, Reverse(used))
    });
    families.into_iter().flatten().collect()
}

/// The rows to be built of a long list: those in sight and `spare` above and below. `sizes` are the rows' heights, with what is between two.
/// Before them and after them so much is left free.
pub(super) fn in_sight(
    sizes: impl Iterator<Item = f32>,
    sight: std::ops::Range<f32>,
    spare: f32,
) -> (std::ops::Range<usize>, f32, f32) {
    let sight = sight.start - spare..sight.end + spare;
    let (mut before, mut after, mut at) = (0., 0., 0.);
    let (mut first, mut end) = (None, 0);
    for (ix, size) in sizes.enumerate() {
        let (top, bottom) = (at, at + size);
        at = bottom;
        if bottom <= sight.start {
            before += size;
        } else if top >= sight.end {
            after += size;
        } else {
            first.get_or_insert(ix);
            end = ix + 1;
        }
    }
    (first.unwrap_or(end)..end, before, after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn thread(id: &str, project: &str, more: Value) -> Thread {
        let mut value = json!({
            "id": id, "project_id": project, "title": id, "harness": "fake", "model": null, "interaction_mode": "ask", "cwd": "/",
            "status": "idle", "created_at_ms": 0, "updated_at_ms": 0, "used_at_ms": 1, "native_session_id": "s",
        });
        value
            .as_object_mut()
            .unwrap()
            .extend(more.as_object().unwrap().clone());
        serde_json::from_value(value).unwrap()
    }

    fn project(id: &str) -> Project {
        serde_json::from_value(json!({"id": id, "name": id, "root_path": id, "created_at_ms": 0}))
            .unwrap()
    }

    fn under(id: &str) -> Value {
        json!({"thread_id": id, "kind": "native", "detached": false})
    }

    struct All {
        projects: Vec<Project>,
        threads: Vec<Thread>,
        pinned_projects: Vec<ProjectId>,
        pinned_threads: Vec<ThreadId>,
        folded: HashSet<ThreadId>,
        selected: Option<ThreadId>,
        search: Option<&'static str>,
    }

    impl All {
        fn new(projects: &[&str], threads: Vec<Thread>) -> Self {
            Self {
                projects: projects.iter().map(|id| project(id)).collect(),
                threads,
                pinned_projects: vec![],
                pinned_threads: vec![],
                folded: HashSet::new(),
                selected: None,
                search: None,
            }
        }

        /// The pinned ones, the projects ("name needs open: found") and the chats, "-" for each step they are moved in, "+3" with 3 folded away.
        fn said(&self) -> [Vec<String>; 3] {
            let word = self.search.unwrap_or_default();
            let (name, in_thread) = (
                |name: &str| name.contains(word),
                |t: &Thread, _: &str| t.title.contains(word),
            );
            let lists = Look {
                projects: &self.projects,
                threads: &self.threads,
                plain: &["chats".to_owned().into()],
                pinned_projects: &self.pinned_projects,
                pinned_threads: &self.pinned_threads,
                folded: &self.folded,
                selected: self.selected.as_ref(),
                is_listed: &|t| t.title != "blank",
                finds: self.search.map(|_| Finds {
                    name: &name,
                    thread: &in_thread,
                }),
            }
            .lists();
            let row = |row: &Row| {
                let folded = row
                    .under
                    .filter(|u| u.folded)
                    .map(|u| format!("+{}", u.count));
                format!(
                    "{}{}{}",
                    "-".repeat(row.depth),
                    row.thread.title,
                    folded.unwrap_or_default()
                )
            };
            let of = |of: &OfProject| {
                let found: Vec<_> = of.found.iter().map(row).collect();
                let open = if of.is_open { " open" } else { "" };
                format!(
                    "{} {}{open}: {}",
                    of.project.name,
                    of.needs,
                    found.join(" ")
                )
                .trim_end()
                .to_owned()
            };
            [
                lists.pinned.iter().map(row).collect(),
                lists.projects.iter().map(of).collect(),
                lists.chats.iter().map(row).collect(),
            ]
        }
    }

    #[test]
    fn every_chat_is_there_last_used_first() {
        let mut threads: Vec<_> = (0..200)
            .map(|at| {
                thread(
                    &format!("c{at}"),
                    "chats",
                    json!({"used_at_ms": (at * 37) % 200, "updated_at_ms": 999 - at}),
                )
            })
            .collect();
        threads.push(thread("closed", "chats", json!({"status": "archived"})));
        threads.push(thread("blank", "chats", json!({})));
        threads.push(thread(
            "draft",
            "chats",
            json!({"native_session_id": null, "used_at_ms": null, "draft": "hm"}),
        ));
        threads.push(thread("in a project", "p", json!({})));
        let [pinned, projects, chats] = All::new(&["chats", "p"], threads).said();
        assert!(pinned.is_empty());
        assert_eq!(projects, ["p 0:"]);
        assert_eq!(chats.len(), 201);
        assert_eq!(chats[0], "draft");
        // 37 × 27 = 999 = 199 in 200.
        assert_eq!(chats[1], "c27");
        let used = |name: &str| (name[1..].parse::<i32>().unwrap() * 37) % 200;
        assert!(
            chats[1..]
                .windows(2)
                .all(|two| used(&two[0]) > used(&two[1]))
        );
    }

    #[test]
    fn a_project_says_how_much_waits_in_it() {
        let role = |n: u32| json!({"kind": "thread", "number": n, "started_by": "person"});
        let threads = vec![
            thread(
                "own",
                "p",
                json!({"role": {"kind": "coordinator"}, "status": "waiting_approval"}),
            ),
            thread(
                "asks",
                "p",
                json!({"role": role(1), "status": "waiting_approval"}),
            ),
            // (The engine says of every failed one that it waits.)
            thread(
                "failed",
                "p",
                json!({"role": role(2), "status": "error", "waits_for_person": true}),
            ),
            thread("works", "p", json!({"role": role(3), "status": "running"})),
            thread(
                "closed",
                "p",
                json!({"role": role(4), "status": "archived"}),
            ),
            thread(
                "broken",
                "q",
                json!({"role": {"kind": "coordinator"}, "status": "error", "waits_for_person": true}),
            ),
        ];
        let mut all = All::new(&["p", "q"], threads);
        all.selected = Some("works".to_owned().into());
        assert_eq!(
            all.said(),
            [vec![], vec!["p 3 open:".to_owned(), "q 0:".into()], vec![]]
        );
        all.pinned_projects = vec!["q".to_owned().into()];
        assert_eq!(all.said()[1], ["q 0:", "p 3 open:"]);
    }

    #[test]
    fn what_came_from_a_chat_stands_under_it() {
        let threads = vec![
            thread("new", "chats", json!({"used_at_ms": 50})),
            thread("old", "chats", json!({"used_at_ms": 1})),
            thread(
                "of old",
                "chats",
                json!({"used_at_ms": 90, "parent": under("old")}),
            ),
            thread(
                "of that",
                "chats",
                json!({"used_at_ms": 5, "parent": under("of old")}),
            ),
            thread(
                "other",
                "chats",
                json!({"used_at_ms": 7, "parent": under("old")}),
            ),
            thread(
                "of one that is gone",
                "chats",
                json!({"used_at_ms": 3, "parent": under("gone")}),
            ),
        ];
        let mut all = All::new(&["chats"], threads);
        let gone = "of one that is gone";
        assert_eq!(
            all.said()[2],
            ["old", "-of old", "--of that", "-other", "new", gone]
        );
        all.folded = HashSet::from(["of old".to_owned().into()]);
        assert_eq!(all.said()[2], ["old", "-of old+1", "-other", "new", gone]);
        // Folded, it has the place of what it hides no longer.
        all.folded = HashSet::from(["old".to_owned().into()]);
        assert_eq!(all.said()[2], ["new", gone, "old+3"]);
        all.folded.clear();
        all.pinned_threads = vec!["new".to_owned().into(), "old".to_owned().into()];
        assert_eq!(
            all.said(),
            [
                ["new", "old", "-of old", "--of that", "-other"]
                    .map(str::to_owned)
                    .to_vec(),
                vec![],
                vec![gone.to_owned()]
            ]
        );
    }

    /// Nothing the engine sends makes it go round for ever, or loses a chat.
    #[test]
    fn a_ring_of_chats_ends() {
        let threads = vec![
            thread("a", "chats", json!({"parent": under("b")})),
            thread("b", "chats", json!({"parent": under("a")})),
            thread("self", "chats", json!({"parent": under("self")})),
        ];
        let mut all = All::new(&["chats"], threads);
        assert_eq!(all.said()[2].len(), 3);
        all.pinned_threads = vec!["self".to_owned().into()];
        assert_eq!(all.said()[0], ["self"]);
        assert_eq!(all.said()[2].len(), 2);
    }

    #[test]
    fn a_search_finds_in_projects_and_what_is_closed() {
        let threads = vec![
            thread("red", "chats", json!({})),
            thread("red and closed", "chats", json!({"status": "archived"})),
            thread("blue", "chats", json!({})),
            thread("red too", "p", json!({})),
        ];
        let mut all = All::new(&["p", "red garden", "q"], threads);
        all.search = Some("red");
        let [_, projects, chats] = all.said();
        assert_eq!(projects, ["p 0: red too", "red garden 0:"]);
        assert_eq!(chats, ["red", "red and closed"]);
    }

    #[test]
    fn only_rows_in_sight_are_built() {
        let sizes = || std::iter::repeat_n(10., 1000);
        assert_eq!(in_sight(sizes(), 0. ..100., 20.), (0..12, 0., 9880.));
        assert_eq!(
            in_sight(sizes(), 5000. ..5100., 20.),
            (498..512, 4980., 4880.)
        );
        // Scrolled past its end, or not there yet.
        assert_eq!(
            in_sight(sizes(), 20_000. ..20_100., 20.),
            (0..0, 10_000., 0.)
        );
        assert_eq!(in_sight(sizes(), -500. ..-400., 20.), (0..0, 0., 10_000.));
        assert_eq!(in_sight([].into_iter(), 0. ..100., 20.), (0..0, 0., 0.));
        // Whatever is left out has its room.
        for from in [-300., 0., 777., 9950.] {
            let (rows, before, after) = in_sight(sizes(), from..from + 100., 15.);
            assert_eq!(before + rows.len() as f32 * 10. + after, 10_000.);
        }
    }
}
