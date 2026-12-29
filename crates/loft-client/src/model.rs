// Changed for Aere Agents.
//! Client-side mirrors of daemon projections. Pure data; the UI wraps these in
//! GPUI entities.

use loft_protocol::{
    Automation, Delta, Event, EventEnvelope, Item, ItemId, Project, RequestStatus, RuntimeRequest,
    Snapshot, Thread, ThreadId, Turn, TurnStatus,
};

#[derive(Debug, Default, Clone)]
pub struct WorkspaceModel {
    pub seq: u64,
    pub projects: Vec<Project>,
    /// Most recently updated first.
    pub threads: Vec<Thread>,
    /// Oldest first.
    pub automations: Vec<Automation>,
    pub loaded: bool,
}

impl WorkspaceModel {
    pub fn apply_snapshot(&mut self, snapshot: Snapshot) {
        if let Snapshot::Workspace {
            seq,
            projects,
            threads,
            automations,
        } = snapshot
        {
            self.seq = seq;
            self.projects = projects;
            self.threads = threads;
            self.automations = automations;
            self.loaded = true;
            self.sort();
        }
    }

    /// Returns `true` if anything changed.
    pub fn apply_event(&mut self, env: &EventEnvelope) -> bool {
        if env.seq <= self.seq {
            return false;
        }
        self.seq = env.seq;
        match &env.event {
            Event::ProjectAdded { project } => {
                if !self.projects.iter().any(|p| p.id == project.id) {
                    self.projects.push(project.clone());
                }
            }
            Event::ProjectUpdated { project } => {
                match self.projects.iter_mut().find(|p| p.id == project.id) {
                    Some(p) => *p = project.clone(),
                    None => self.projects.push(project.clone()),
                }
            }
            Event::ProjectRemoved { project_id } => {
                self.projects.retain(|p| &p.id != project_id);
                self.threads.retain(|t| &t.project_id != project_id);
                self.automations
                    .retain(|a| &a.spec.project_id != project_id);
            }
            Event::AutomationUpdated { automation } => {
                match self.automations.iter_mut().find(|a| a.id == automation.id) {
                    Some(a) => *a = automation.clone(),
                    None => self.automations.push(automation.clone()),
                }
            }
            Event::AutomationDeleted { automation_id } => {
                self.automations.retain(|a| &a.id != automation_id);
            }
            Event::ThreadCreated { thread } | Event::ThreadUpdated { thread } => {
                match self.threads.iter_mut().find(|t| t.id == thread.id) {
                    Some(t) => *t = thread.clone(),
                    None => self.threads.push(thread.clone()),
                }
                self.sort();
            }
            Event::ThreadDeleted { thread_id } => {
                self.threads.retain(|t| &t.id != thread_id);
            }
            _ => return false,
        }
        true
    }

    pub fn thread(&self, id: &ThreadId) -> Option<&Thread> {
        self.threads.iter().find(|t| &t.id == id)
    }

    fn sort(&mut self) {
        self.threads
            .sort_by_key(|t| std::cmp::Reverse(t.updated_at_ms));
    }
}

#[derive(Debug, Clone)]
pub struct ThreadModel {
    pub seq: u64,
    pub thread: Thread,
    pub turns: Vec<Turn>,
    /// Ordered by `ordinal`.
    pub items: Vec<Item>,
    pub requests: Vec<RuntimeRequest>,
    /// Messages waiting for the running turn to complete, in order (the
    /// daemon holds and sends them).
    pub queue: Vec<loft_protocol::QueuedMessage>,
    /// Earlier turns are still at the daemon (a long thread comes in part).
    pub older: bool,
    /// The turns before those the snapshot carried: each one's message and
    /// the start of its reply. See [`Self::not_loaded`].
    pub outline: Vec<loft_protocol::TurnOutline>,
    /// Items of earlier pages that changed before their page came.
    pub early: std::collections::HashMap<loft_protocol::ItemId, Item>,
}

impl ThreadModel {
    pub fn from_snapshot(snapshot: Snapshot) -> Option<Self> {
        match snapshot {
            Snapshot::Thread {
                seq,
                thread,
                turns,
                mut items,
                requests,
                queue,
                older,
                outline,
            } => {
                items.sort_by_key(|i| i.ordinal);
                Some(Self {
                    seq,
                    thread,
                    turns,
                    items,
                    requests,
                    queue,
                    older,
                    outline,
                    early: Default::default(),
                })
            }
            _ => None,
        }
    }

    pub fn apply_event(&mut self, env: &EventEnvelope) -> bool {
        if env.seq <= self.seq {
            return false;
        }
        self.seq = env.seq;
        match &env.event {
            Event::ThreadCreated { thread } | Event::ThreadUpdated { thread } => {
                if thread.id != self.thread.id {
                    return false;
                }
                self.thread = thread.clone();
            }
            Event::TurnStarted { turn } | Event::TurnUpdated { turn } => {
                match self.turns.iter_mut().find(|t| t.id == turn.id) {
                    Some(t) => *t = turn.clone(),
                    None => self.turns.push(turn.clone()),
                }
            }
            Event::ItemUpserted { item } => self.upsert_item(item.clone()),
            Event::RequestOpened { request } | Event::RequestUpdated { request } => {
                match self.requests.iter_mut().find(|r| r.id == request.id) {
                    Some(r) => *r = request.clone(),
                    None => self.requests.push(request.clone()),
                }
            }
            Event::QueueUpdated { thread_id, queue } => {
                if thread_id != &self.thread.id {
                    return false;
                }
                self.queue = queue.clone();
            }
            Event::ProjectAdded { .. }
            | Event::ProjectUpdated { .. }
            | Event::ProjectRemoved { .. }
            | Event::ThreadDeleted { .. }
            | Event::AutomationUpdated { .. }
            | Event::AutomationDeleted { .. }
            | Event::NotesChanged { .. }
            | Event::ModelsChanged { .. }
            | Event::ProjectContextChanged { .. }
            | Event::ArtifactsChanged { .. } => return false,
        }
        true
    }

    /// Apply a streaming chunk, de-duplicating by byte offset.
    pub fn apply_delta(&mut self, delta: &Delta) -> bool {
        let Some(item) = self.items.iter_mut().find(|i| i.id == delta.item_id) else {
            return false;
        };
        let Some(buf) = item.body.stream_text_mut(delta.channel) else {
            return false;
        };
        let have = buf.len();
        let end = delta.offset + delta.text.len();
        if end <= have {
            return false; // already contained in the snapshot
        }
        if delta.offset > have {
            // A gap: we missed chunks. The next item snapshot will fix it.
            tracing::debug!(item = %delta.item_id, have, offset = delta.offset, "delta gap");
            return false;
        }
        let skip = have - delta.offset;
        match delta.text.get(skip..) {
            Some(rest) => buf.push_str(rest),
            None => return false,
        }
        true
    }

    fn upsert_item(&mut self, item: Item) {
        let first = self.first_ordinal();
        match self.items.iter_mut().find(|i| i.id == item.id) {
            Some(existing) => {
                // Keep locally streamed text if the event snapshot is older.
                *existing = item;
            }
            // It comes with its page. Here it would say that all after it is here too.
            None if self.older
                && item.parent_id.is_none()
                && first.is_some_and(|at| item.ordinal < at) =>
            {
                self.early.insert(item.id.clone(), item);
            }
            None => {
                let pos = self.items.partition_point(|i| i.ordinal <= item.ordinal);
                self.items.insert(pos, item);
            }
        }
    }

    /// A page of earlier items, as they are by now: what changed while the
    /// page was on its way is newer than what it brings.
    pub fn brought_up_to_date(&mut self, mut page: Vec<Item>) -> Vec<Item> {
        for item in &mut page {
            if let Some(newer) = self.early.remove(&item.id)
                && newer.updated_at_ms >= item.updated_at_ms
            {
                *item = newer;
            }
        }
        page
    }

    /// Take in items fetched apart from the snapshot (earlier turns, a
    /// subagent's steps). One already here stays as it is if it is as new:
    /// events may have updated it since the fetch was asked for. Returns
    /// how many came in ahead of the first item already here.
    pub fn merge(&mut self, items: Vec<Item>) -> usize {
        let first = self.items.first().map(|i| i.ordinal);
        let mut ahead = 0;
        let mut index: std::collections::HashMap<loft_protocol::ItemId, usize> = self
            .items
            .iter()
            .enumerate()
            .map(|(ix, i)| (i.id.clone(), ix))
            .collect();
        for item in items {
            match index.get(&item.id) {
                Some(&ix) => {
                    if self.items[ix].updated_at_ms < item.updated_at_ms {
                        self.items[ix] = item;
                    }
                }
                None => {
                    if first.is_none_or(|first| item.ordinal < first) {
                        ahead += 1;
                    }
                    index.insert(item.id.clone(), self.items.len());
                    self.items.push(item);
                }
            }
        }
        self.items.sort_by_key(|i| i.ordinal);
        ahead
    }

    /// The outlined turns whose items aren't here yet, oldest first.
    pub fn not_loaded(&self) -> impl DoubleEndedIterator<Item = &loft_protocol::TurnOutline> {
        let first = self.first_ordinal();
        self.outline
            .iter()
            .filter(move |o| first.is_none_or(|first| o.message.ordinal < first))
    }

    /// Where the earliest turn here starts: the page before it comes next.
    pub fn first_ordinal(&self) -> Option<u64> {
        self.items
            .iter()
            .find(|i| i.parent_id.is_none())
            .map(|i| i.ordinal)
    }

    pub fn running_turn(&self) -> Option<&Turn> {
        self.turns
            .iter()
            .rev()
            .find(|t| t.status == TurnStatus::Running)
    }

    pub fn open_requests(&self) -> impl Iterator<Item = &RuntimeRequest> {
        self.requests
            .iter()
            .filter(|r| r.status == RequestStatus::Open)
    }

    /// The open request, when it is the only one: a key press that names none
    /// can be for no other. One the agent waits for comes before what its
    /// reviewer held back.
    pub fn only_open_request(&self) -> Option<&RuntimeRequest> {
        let only = |is_held: bool| {
            let mut open = self.open_requests().filter(|r| r.is_held() == is_held);
            (open.next(), open.next().is_none())
        };
        match only(false) {
            (None, _) => match only(true) {
                (one, true) => one,
                _ => None,
            },
            (one, true) => one,
            _ => None,
        }
    }

    /// A key press that names no request is for this one.
    pub fn is_only_request(&self, id: &loft_protocol::RequestId) -> bool {
        self.only_open_request().is_some_and(|only| only.id == *id)
    }

    /// The request a shortcut's `decision` answers: the only one open, when
    /// its card is on the screen and offers that.
    pub fn request_for_key(
        &self,
        on_screen: &std::collections::HashSet<loft_protocol::RequestId>,
        decision: loft_protocol::DecisionKind,
    ) -> Option<&RuntimeRequest> {
        self.only_open_request()
            .filter(|req| on_screen.contains(&req.id) && req.options.contains(&decision))
    }

    /// An agent can ask more than once about one step.
    pub fn open_requests_of(&self, item: &ItemId) -> impl Iterator<Item = &RuntimeRequest> {
        self.open_requests()
            .filter(move |r| r.item_id.as_ref() == Some(item))
    }

    /// The item's open request, else its last one.
    pub fn request_for_item(&self, item: &ItemId) -> Option<&RuntimeRequest> {
        self.requests
            .iter()
            .filter(|r| r.item_id.as_ref() == Some(item))
            .max_by_key(|r| (r.status == RequestStatus::Open, r.opened_at_ms))
    }

    pub fn last_turn(&self) -> Option<&Turn> {
        self.turns.iter().max_by_key(|t| t.ordinal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loft_protocol::*;

    fn model_with_item(text: &str) -> (ThreadModel, ItemId) {
        let thread = Thread {
            id: ThreadId::new(),
            project_id: ProjectId::new(),
            title: "t".into(),
            harness: HarnessId::claude(),
            cwd: "/".into(),
            model: None,
            permission_mode: None,
            mode_id: None,
            mode_open: false,
            mode_unsure: false,
            effort: None,
            native_session_id: None,
            status: ThreadStatus::Running,
            created_at_ms: 0,
            updated_at_ms: 0,
            workspace: Default::default(),
            parent: None,
            slash_commands: Vec::new(),
            command_info: Vec::new(),
            started_at_ms: None,
            draft: None,
            waiting_on: Vec::new(),
            stopped_at_ms: None,
            limit: None,
            low: None,
            ran_low: false,
            left: None,
            starts_again: false,
            waits_for_person: false,
            used_at_ms: None,
            is_unread: false,
            automation_id: None,
            pull_request: None,
            landed: false,
            suggestion: None,
            handover: None,
            harness_sessions: Default::default(),
            role: None,
            doing: None,
            own_model: false,
        };
        let item = Item {
            id: ItemId::new(),
            thread_id: thread.id.clone(),
            turn_id: None,
            ordinal: 0,
            status: ItemStatus::InProgress,
            body: ItemBody::AssistantMessage { text: text.into() },
            updated_at_ms: 0,
            parent_id: None,
            started_at_ms: None,
        };
        let id = item.id.clone();
        let m = ThreadModel::from_snapshot(Snapshot::Thread {
            seq: 5,
            thread,
            turns: vec![],
            items: vec![item],
            requests: vec![],
            queue: vec![],
            older: false,
            outline: vec![],
        })
        .unwrap();
        (m, id)
    }

    /// Earlier turns come in ahead of what is here; an item an event has
    /// updated since stays as the event left it.
    #[test]
    fn fetched_items_merge_in_order_without_undoing_events() {
        let (mut m, id) = model_with_item("now");
        m.items[0].ordinal = 10;
        m.items[0].updated_at_ms = 50;
        let mut earlier = m.items[0].clone();
        earlier.id = ItemId::new();
        earlier.ordinal = 3;
        let mut stale = m.items[0].clone();
        stale.body = ItemBody::AssistantMessage {
            text: "stale".into(),
        };
        stale.updated_at_ms = 40;
        assert_eq!(m.merge(vec![earlier.clone(), stale]), 1);
        assert_eq!(m.items.len(), 2);
        assert_eq!(m.items[0].id, earlier.id);
        assert_eq!(m.items[1].id, id);
        assert!(matches!(&m.items[1].body, ItemBody::AssistantMessage { text } if text == "now"));
        assert_eq!(m.first_ordinal(), Some(3));
    }

    #[test]
    fn an_item_of_a_page_that_isnt_here_waits_for_its_page() {
        let (mut m, id) = model_with_item("hello");
        let mut item = m.items[0].clone();
        assert_eq!(item.id, id);
        m.items[0].ordinal = 10;
        m.older = true;
        let mut hears = |m: &mut ThreadModel, name: &str, ordinal: u64| {
            item.id = loft_protocol::ItemId(name.into());
            item.ordinal = ordinal;
            m.upsert_item(item.clone());
        };
        hears(&mut m, "above", 5);
        hears(&mut m, "below", 11);
        let ids = |m: &ThreadModel| m.items.iter().map(|i| i.ordinal).collect::<Vec<_>>();
        assert_eq!(ids(&m), [10, 11]);
        // The page was read before it changed, or after.
        for (read_at, stays) in [(40, 50), (50, 50), (60, 60)] {
            let mut item = m.items[0].clone();
            (item.id, item.ordinal) = (loft_protocol::ItemId("card".into()), 7);
            item.updated_at_ms = 50;
            m.upsert_item(item.clone());
            item.updated_at_ms = read_at;
            let page = m.brought_up_to_date(vec![item]);
            assert_eq!(page[0].updated_at_ms, stays);
            assert_eq!(m.early.len(), 1);
        }
        // Nothing is missing any more.
        m.older = false;
        hears(&mut m, "above", 5);
        assert_eq!(ids(&m), [5, 10, 11]);
    }

    #[test]
    fn requests_about_one_step_are_all_seen() {
        let (mut m, id) = model_with_item("");
        let ask = |at, status| RuntimeRequest {
            id: RequestId::new(),
            thread_id: ThreadId::new(),
            turn_id: None,
            item_id: Some(id.clone()),
            kind: RequestKind::ToolApproval,
            title: String::new(),
            detail: Default::default(),
            options: vec![],
            status,
            decision: None,
            opened_at_ms: at,
            reply: None,
        };
        m.requests = vec![
            ask(1, RequestStatus::Open),
            ask(2, RequestStatus::Open),
            ask(3, RequestStatus::Resolved),
        ];
        assert_eq!(m.open_requests_of(&id).count(), 2);
        assert_eq!(m.open_requests_of(&ItemId::new()).count(), 0);
        assert_eq!(m.request_for_item(&id).unwrap().opened_at_ms, 2);
        assert!(m.only_open_request().is_none());
        m.requests[1].status = RequestStatus::Expired;
        assert_eq!(m.only_open_request().unwrap().opened_at_ms, 1);
        assert_eq!(m.request_for_item(&id).unwrap().opened_at_ms, 1);
        m.requests[0].status = RequestStatus::Resolved;
        assert!(m.only_open_request().is_none());
        assert_eq!(m.request_for_item(&id).unwrap().opened_at_ms, 3);
        // What its reviewer held back comes after what the agent waits for.
        let mut held = ask(4, RequestStatus::Open);
        held.detail = serde_json::json!({ loft_protocol::HELD: {} });
        m.requests = vec![held.clone(), ask(5, RequestStatus::Open)];
        assert_eq!(m.only_open_request().unwrap().opened_at_ms, 5);
        assert!(!m.is_only_request(&held.id));
        m.requests.push(ask(6, RequestStatus::Open));
        assert!(m.only_open_request().is_none());
        m.requests.truncate(1);
        assert!(m.is_only_request(&held.id));
        m.requests.push(held);
        assert!(m.only_open_request().is_none());
    }

    #[test]
    fn a_shortcut_answers_the_only_request_and_only_on_the_screen() {
        let (mut m, _) = model_with_item("");
        let ask = |id: &RequestId| RuntimeRequest {
            id: id.clone(),
            thread_id: ThreadId::new(),
            turn_id: None,
            item_id: None,
            kind: RequestKind::ToolApproval,
            title: String::new(),
            detail: Default::default(),
            options: vec![DecisionKind::AllowOnce, DecisionKind::Deny],
            status: RequestStatus::Open,
            decision: None,
            opened_at_ms: 0,
            reply: None,
        };
        let (one, two) = (RequestId::new(), RequestId::new());
        let once = DecisionKind::AllowOnce;
        let mut on_screen = std::collections::HashSet::from([two.clone()]);
        m.requests = vec![ask(&one)];
        assert!(m.request_for_key(&on_screen, once).is_none());
        on_screen.insert(one.clone());
        assert_eq!(m.request_for_key(&on_screen, once).unwrap().id, one);
        // Not offered.
        let always = DecisionKind::AllowSession;
        assert!(m.request_for_key(&on_screen, always).is_none());
        // Two open: which one is meant?
        m.requests.push(ask(&two));
        assert!(m.request_for_key(&on_screen, once).is_none());
    }

    fn delta(m: &ThreadModel, id: &ItemId, offset: usize, text: &str) -> Delta {
        Delta {
            thread_id: m.thread.id.clone(),
            item_id: id.clone(),
            channel: DeltaChannel::Text,
            offset,
            text: text.into(),
        }
    }

    fn text(m: &ThreadModel) -> String {
        match &m.items[0].body {
            ItemBody::AssistantMessage { text } => text.clone(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn deltas_dedupe_against_snapshot() {
        let (mut m, id) = model_with_item("hello ");
        // Fully contained → ignored.
        assert!(!m.apply_delta(&delta(&m, &id, 0, "hello ")));
        // Overlapping → only the new suffix is applied.
        assert!(m.apply_delta(&delta(&m, &id, 3, "lo world")));
        assert_eq!(text(&m), "hello world");
        // Contiguous.
        assert!(m.apply_delta(&delta(&m, &id, 11, "!")));
        // Gap → ignored.
        assert!(!m.apply_delta(&delta(&m, &id, 50, "?")));
        assert_eq!(text(&m), "hello world!");
    }

    #[test]
    fn stale_events_are_ignored() {
        let (mut m, _) = model_with_item("");
        let env = EventEnvelope {
            seq: 3,
            at_ms: 0,
            event: Event::ThreadUpdated {
                thread: m.thread.clone(),
            },
        };
        assert!(!m.apply_event(&env));
    }
}
