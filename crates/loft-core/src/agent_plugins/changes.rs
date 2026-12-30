// Changed for Aere Agents: new here.
//! What the person changes of an agent: every one is a press of theirs.

use super::*;
use crate::project_shared::{put_in, sentence};
use aere_kit::{Contents, MANIFESTS};
use loft_harness::plugins::{Stopped, name_of};
use loft_protocol::{AgentBrings, AgentPlugin};

/// The person pressed for one that isn't the newest any more.
pub(super) const OTHER_VERSION: &str = "There is another version by now. Try again.";

/// Looked at once it is this change's turn: why it isn't to be any more.
pub(super) type First = Box<dyn FnOnce(&Arc<Core>) -> Said<()> + Send>;

/// For one agent, in its turn.
pub(super) enum Work {
    Turn(AgentItem, bool),
    /// One of npm's, to that version, or to the newest.
    Update(String, Option<String>),
    /// The plugin that the person looks at, as they were shown it.
    AddLooked(page::Shown),
    Remove(AgentItem),
    PutBack(String),
    AddServer(OwnServer),
    AddSkill(PathBuf),
    AddMarketplace(String),
    AddPackage(String),
    /// What the person said yes to, and what Claude Code has.
    BringOver(Vec<AgentBrings>),
    OwnFolder,
}

impl Core {
    pub(crate) async fn change_agent(
        self: &Arc<Self>,
        agent: HarnessId,
        change: AgentChange,
    ) -> CoreResult<Response> {
        let unused = |why: Refusal| refused(why.0);
        self.check_used(&agent).map_err(unused)?;
        // (It runs to its end, also when nobody waits for it any more.)
        let (core, changing) = (self.clone(), self.board.begins());
        let work = tokio::spawn(async move {
            let _changing = changing;
            core.change(&agent, change).await
        });
        let done = work.await.map_err(crate::internal)?;
        done.map(|done| Response::AgentChanged { done })
            .map_err(|why| refused(why.0))
    }

    async fn change(
        self: &Arc<Self>,
        agent: &HarnessId,
        change: AgentChange,
    ) -> Said<AgentChanged> {
        let updating =
            |item: &AgentItem| UnderWay::Busy(AgentBusy::Updating { item: item.clone() });
        let removing =
            |item: &AgentItem| UnderWay::Busy(AgentBusy::Removing { item: item.clone() });
        let adding = |id: &str| UnderWay::Busy(AgentBusy::Adding { id: id.to_owned() });
        let (mark, work) = match change {
            AgentChange::Turn { item, is_on } => {
                let mark = UnderWay::Turn(item.clone(), is_on);
                (Some(mark), Work::Turn(item, is_on))
            }
            AgentChange::Update { id } => {
                let item = AgentItem::Plugin { id: id.clone() };
                (Some(updating(&item)), Work::Update(id, None))
            }
            AgentChange::AddLooked { look, seen } => {
                let shown = self.shown_in(&look, agent, seen)?;
                let mark = match &shown.has {
                    Some(id) => updating(&AgentItem::Plugin { id: id.clone() }),
                    None => adding(&shown.card),
                };
                (Some(mark), Work::AddLooked(shown))
            }
            AgentChange::Remove { item } => (Some(removing(&item)), Work::Remove(item)),
            AgentChange::PutBack { trashed } => (None, Work::PutBack(trashed)),
            AgentChange::AddServer { name, target } => {
                (None, Work::AddServer(drafted(&name, &target)?))
            }
            AgentChange::AddSkill { path } => (None, Work::AddSkill(path.into())),
            AgentChange::AddMarketplace { repo } => {
                let why = "Type a repository on GitHub, like owner/name.";
                let repo = catalog::repo(&repo).ok_or_else(|| Refusal(why.into()))?;
                (None, Work::AddMarketplace(repo))
            }
            AgentChange::AddPackage { id } => {
                packages::check(&id)?;
                (Some(adding(packages::name_of(&id))), Work::AddPackage(id))
            }
            AgentChange::BringOver { knows } => {
                if agent.as_str() != HarnessId::ANTIGRAVITY {
                    return no("Only Antigravity can take them over.");
                }
                self.check_used(&HarnessId(HarnessId::CLAUDE.into()))?;
                (None, Work::BringOver(knows))
            }
            AgentChange::OwnFolder => (None, Work::OwnFolder),
            AgentChange::MoveTo { item, project_id } => {
                return self.move_to(agent, item, project_id).await;
            }
        };
        self.works(agent, mark, work, None).await
    }

    pub(super) async fn works(
        self: &Arc<Self>,
        agent: &HarnessId,
        mark: Option<UnderWay>,
        work: Work,
        first: Option<First>,
    ) -> Said<AgentChanged> {
        let has_files = matches!(work, Work::Remove(_) | Work::PutBack(_) | Work::AddSkill(_));
        let number = self.under_way(agent, mark);
        // (Nothing changes what Claude Code has while it is brought over.)
        let theirs = matches!(work, Work::BringOver(_));
        let theirs = theirs.then(|| self.turn_of(&HarnessId(HarnessId::CLAUDE.into())));
        let _theirs = match &theirs {
            Some(turn) => Some(turn.lock().await),
            None => None,
        };
        let turn = self.turn_of(agent);
        let _mine = turn.lock().await;
        let (core, of) = (self.clone(), agent.clone());
        let done = aside(move || {
            // (It may have been turned off while this waited.)
            core.check_used(&of)?;
            if let Some(first) = first {
                first(&core)?;
            }
            let away = || {
                Refusal(format!(
                    "{} isn’t on this computer.",
                    crate::forks::harness_display(&of)
                ))
            };
            core.work_on(&core.hands(&of).ok_or_else(away)?, work)
        });
        let done = done.await.unwrap_or_else(|err| no(err.message));
        self.is_done(agent, number).await;
        if has_files {
            self.read_others(agent);
        }
        done
    }

    /// Shown at once.
    fn under_way(self: &Arc<Self>, agent: &HarnessId, mark: Option<UnderWay>) -> u64 {
        let number = self.board.number();
        if let Some(mark) = mark {
            self.see(agent, |seen| seen.under_way.insert(number, mark));
            self.tell_of(agent);
        }
        number
    }

    /// In its turn: the page shows how it really is before what went wrong
    /// is said.
    async fn is_done(self: &Arc<Self>, agent: &HarnessId, number: u64) {
        self.see(agent, |seen| seen.wants_servers = true);
        self.read_now(agent, false).await;
        self.see(agent, |seen| seen.under_way.remove(&number));
        self.tell_of(agent);
    }

    /// Those who look for skills in the same folders, as far as they are
    /// shown.
    fn read_others(self: &Arc<Self>, agent: &HarnessId) {
        let readers = self.see(agent, |seen| seen.readers.clone());
        for other in readers.values().flatten().collect::<BTreeSet<_>>() {
            self.read_again(other);
        }
    }

    fn read_again(self: &Arc<Self>, agent: &HarnessId) {
        if self.see(agent, |seen| seen.phase == AgentPhase::Ready) {
            self.read_soon(agent, false, false);
        }
    }

    /// A server came out of the settings of some, or back into them.
    pub(crate) fn read_agents_again(self: &Arc<Self>) {
        for agent in AGENTS {
            self.read_again(&HarnessId(agent.into()));
        }
    }

    /// Blocking.
    fn work_on(self: &Arc<Self>, hands: &Hands, work: Work) -> Said<AgentChanged> {
        let Hands { plugins, seen, .. } = hands;
        let mut done = AgentChanged::default();
        match work {
            Work::Turn(item, is_on) => {
                plugins.turn(seen.thing(&item)?, is_on).map_err(said)?;
                if let (AgentItem::Plugin { id }, true) = (&item, is_on) {
                    self.is_held_no_more(&hands.agent.id(), id);
                }
            }
            Work::Update(id, to) => {
                let plugin = seen.plugin(&id)?;
                // (Any other has a page, which says what the new one does.)
                let is_npm = plugin.marketplace.as_deref() == Some("npm");
                if !is_npm || hands.agent.id().as_str() != HarnessId::OPENCODE {
                    return no("Open its page to update it.");
                }
                let gone = || Refusal("There is no newer version.".into());
                let version = self.board.packages.newer(plugin).ok_or_else(gone)?;
                if to.is_some_and(|to| to != version) {
                    return no(OTHER_VERSION);
                }
                let pick = Pick {
                    id: format!("{}@{version}", plugin.slug),
                    folder: None,
                };
                plugins.update(plugin, &pick).map_err(said)?;
            }
            Work::AddLooked(shown) => self.add_shown(hands, &shown)?,
            Work::Remove(item) => done.trashed = self.remove_item(hands, &item)?,
            Work::PutBack(token) => {
                let gone = || Refusal("It can’t be put back any more.".into());
                let mut trashed = lock(&self.board.trashed);
                let at = trashed.iter().position(|(one, _, _)| *one == token);
                let (_, _, it) = trashed.remove(at.ok_or_else(gone)?);
                drop(trashed);
                trash::put_back(&it).map_err(|_| {
                    Refusal("It couldn’t be put back: look for it in the Trash.".into())
                })?;
            }
            Work::AddServer(server) => {
                let _alone = self.alone_with_servers()?;
                if hands.server(&server.name)?.is_some() {
                    return no(format!("There’s already a server called {}.", server.name));
                }
                put_in(&hands.agent, &server)?;
            }
            Work::AddSkill(picked) => {
                let places = plugins.places().skills;
                let to = places
                    .first()
                    .ok_or_else(|| Refusal("It has no skills.".into()))?;
                let closed = self.opts().paths.as_ref().map(|paths| paths.private_dir());
                aere_kit::copy_skill(&folder_of(picked), to, closed.as_deref())?;
            }
            Work::AddMarketplace(repo) => {
                plugins.add_marketplace(&repo).map_err(said)?;
                done.said = Some(format!("Added {repo}."));
                let core = self.clone();
                in_the_background(move || core.ask_market_again());
            }
            Work::AddPackage(id) => {
                let pick = Pick { id, folder: None };
                plugins.install(&pick).map_err(said)?;
            }
            Work::BringOver(knows) => {
                let theirs = self.all_of_claude()?;
                let runs = self.runs_of(&theirs);
                let is_new = |runs: &[AgentBrings]| runs.iter().any(|one| !knows.contains(one));
                if is_new(&runs) {
                    done.asks = runs;
                    return Ok(done);
                }
                let (came, ended) = plugins.bring_over().map_err(said)?;
                done.count = Some(came.len() as u32);
                // (Claude Code itself may have got one meanwhile, in a terminal.)
                let now = self.all_of_claude();
                let is_other = !now.is_ok_and(|now| !is_new(&self.runs_of(&now)));
                if is_other {
                    self.is_held(&hands.agent.id(), came.iter().map(|one| &*one.id));
                }
                let kept = keep_off(hands, &came, &theirs, is_other);
                ended.map_err(said)?;
                kept?;
                if is_other && !came.is_empty() {
                    return no(
                        "Claude Code’s plugins may have changed while they came: they are off in Antigravity. Look at them there before you turn them on.",
                    );
                }
            }
            Work::OwnFolder => {
                let folder = plugins.places().own_plugins;
                let folder = folder.ok_or_else(|| Refusal(GONE.into()))?;
                std::fs::create_dir_all(&folder)?;
                done.folder = Some(folder.to_string_lossy().into_owned());
            }
        }
        Ok(done)
    }

    /// Every plugin of Claude Code's, those of a project too. Blocking.
    fn all_of_claude(self: &Arc<Self>) -> Said<Vec<AgentPlugin>> {
        let id = HarnessId(HarnessId::CLAUDE.into());
        let away = || Refusal("Claude Code isn’t on this computer.".into());
        let hands = self.hands(&id).ok_or_else(away)?;
        hands.plugins.all_plugins().map_err(said)
    }

    /// What Antigravity would run or reach by itself once it has `theirs`.
    /// Blocking.
    fn runs_of(self: &Arc<Self>, theirs: &[AgentPlugin]) -> Vec<AgentBrings> {
        let cards = self.shop.get().map(|shop| shop.markets.cards());
        let cards = cards.as_ref().map_or(&[][..], |cards| &cards[..]);
        let mut found = Vec::new();
        for plugin in theirs {
            let name = match plugin.title.is_empty() {
                true => catalog::title(name_of(plugin)),
                false => plugin.title.clone(),
            };
            let runs = match self.by_itself(plugin, cards) {
                Some(contents) if contents.is_nothing() => continue,
                Some(contents) => AgentBrings {
                    name,
                    runs: Some(words::by_itself(&contents)),
                    seen: mark_of(&contents),
                },
                None => AgentBrings {
                    name,
                    ..AgentBrings::default()
                },
            };
            if !found.contains(&runs) {
                found.push(runs);
            }
        }
        found
    }

    /// `None`: Aere can't tell.
    fn by_itself(self: &Arc<Self>, plugin: &AgentPlugin, cards: &[Listing]) -> Option<Contents> {
        let claude = HarnessId(HarnessId::CLAUDE.into());
        let folder = Path::new(plugin.folder.as_ref()?);
        let offered = || {
            let (_, offer) = card_of(cards, &plugin.id, &claude)?;
            Some(offer.manifest.clone())
        };
        let entry = catalog::claude_entry(folder).ok()?.or_else(offered);
        // (Without a manifest it is what its marketplace says it is.)
        let has_own = || MANIFESTS.iter().any(|path| folder.join(path).is_file());
        if entry.is_none() && !has_own() {
            return None;
        }
        // As both read them: each has lists that mean something only to it.
        let mut all = Contents::default();
        for agent in [HarnessId::CLAUDE, HarnessId::ANTIGRAVITY] {
            let agent = HarnessId(agent.into());
            let has = self
                .own_copy(plugin, &agent, entry.clone().flatten())
                .ok()?;
            all = all.with(has.contents.by_itself());
        }
        Some(all)
    }

    /// The person changed what an agent's own marketplaces are.
    fn ask_market_again(self: &Arc<Self>) {
        let Some(shop) = self.shop() else { return };
        // (What is being read now may be from before.)
        let begun = Instant::now();
        while shop.markets.is_loading() && begun.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(100));
        }
        shop.markets.ask_agents_again();
    }

    /// Its token in the trash, if it is there and can be put back.
    fn remove_item(self: &Arc<Self>, hands: &Hands, item: &AgentItem) -> Said<Option<String>> {
        let Hands { plugins, seen, .. } = hands;
        // (Only what was found where the agent looks.)
        let (name, place) = match item {
            AgentItem::Plugin { id } => {
                plugins.remove(seen.plugin(id)?).map_err(said)?;
                self.is_held_no_more(&hands.agent.id(), id);
                return Ok(None);
            }
            AgentItem::Server { name } => {
                let _alone = self.alone_with_servers()?;
                let gone = || Refusal(GONE.into());
                let server = hands.server(name)?.ok_or_else(gone)?;
                let removed = hands.agent.remove(&server);
                // What its settings say counts, not how its command ended.
                return match (hands.server(name)?, removed) {
                    (None, _) => Ok(None),
                    (Some(_), Err(err)) => no(sentence(&err, &server)),
                    (Some(_), Ok(())) => no(format!("{} still has it.", hands.name())),
                };
            }
            AgentItem::Skill { folder } => {
                let skill = seen.skill(folder)?;
                (skill.name.clone(), skill.folder.clone())
            }
            AgentItem::File { path } => {
                let is_it = |extra: &&AgentExtra| {
                    matches!(extra.kind, ExtraKind::Command | ExtraKind::Helper)
                        && extra.file.as_ref() == Some(path)
                };
                let extra = seen.extras.iter().find(is_it);
                let extra = extra.ok_or_else(|| Refusal(GONE.into()))?;
                (extra.name.clone(), PathBuf::from(path))
            }
            AgentItem::App { .. } => return no("It is part of your ChatGPT account."),
        };
        let failed = |err| Refusal(format!("{name} couldn’t be moved to the Trash: {err}"));
        let trashed = trash::put(&place, &hands.agent.env).map_err(failed)?;
        Ok(trashed.map(|it| {
            let token = uuid::Uuid::new_v4().to_string();
            let mut all = lock(&self.board.trashed);
            all.push((token.clone(), hands.agent.id(), it));
            if all.len() > MOST_TRASHED {
                all.remove(0);
            }
            token
        }))
    }

    // -- only in one project ------------------------------------------------

    /// The project gets it, and then the agent goes without: it is never in
    /// neither place.
    async fn move_to(
        self: &Arc<Self>,
        agent: &HarnessId,
        item: AgentItem,
        project: ProjectId,
    ) -> Said<AgentChanged> {
        let say = |err: ErrorBody| Refusal(err.message);
        let of = self.project(&project).map_err(say)?;
        self.check_not_archived(&of).map_err(say)?;
        let kit = self.kit_of(&project).map_err(say)?;
        let mark = UnderWay::Busy(AgentBusy::Updating { item: item.clone() });
        let number = self.under_way(agent, Some(mark));
        let turn = self.turn_of(agent);
        let _mine = turn.lock().await;
        let mut done = AgentChanged::default();
        let result = match &item {
            AgentItem::Server { name } => {
                let moved = self.move_from(&project, name.clone(), agent.clone());
                moved.await.map(|left| done.said = left).map_err(say)
            }
            _ => {
                let (core, id, item) = (self.clone(), agent.clone(), item.clone());
                let work = move || {
                    core.check_used(&id)?;
                    let hands = core.hands(&id).ok_or_else(|| Refusal(GONE.into()))?;
                    core.move_files(&hands, &kit, &item)
                };
                let moved = aside(work).await.map_err(say).and_then(|moved| moved);
                match self.context_changed(&of, true).await {
                    Ok(()) => moved,
                    Err(err) => moved.and(no(err.message)),
                }
            }
        };
        self.is_done(agent, number).await;
        self.read_others(agent);
        result.map(|()| done)
    }

    /// Blocking.
    fn move_files(
        self: &Arc<Self>,
        hands: &Hands,
        kit: &aere_kit::Kit,
        item: &AgentItem,
    ) -> Said<()> {
        let Hands { plugins, seen, .. } = hands;
        match item {
            AgentItem::Skill { folder } => {
                let skill = seen.skill(folder)?;
                let closed = self.opts().paths.as_ref().map(|paths| paths.private_dir());
                kit.add_skill(&skill.folder, closed.as_deref())?;
                self.remove_item(hands, item).map(|_| ())
            }
            AgentItem::Plugin { id } => {
                let plugin = seen.plugin(id)?;
                let shop = self.shop().ok_or_else(|| Refusal(NO_MARKET.into()))?;
                let cards = shop.markets.cards();
                let (card, offer) = card_of(&cards, id, &hands.agent.id())
                    .ok_or_else(|| Refusal("Its marketplace doesn’t have it any more.".into()))?;
                let look = Look::at(offer, &*shop.web, &shop.archives, &|| false)?;
                // (A project gets what the marketplace has now, which may not
                // be what is here.)
                if !self.is_known(&look, plugin, offer, &hands.agent.id()) {
                    return no(
                        "Its marketplace has another version by now. Add it from the project’s Context tab, then remove it here.",
                    );
                }
                let mut asked = words::asked(&look.contents).into_iter();
                if let Some(ask) = asked.find(|ask| !ask.is_optional) {
                    return no(format!(
                        "It needs {}. Add it from the project’s Context tab, then remove it here.",
                        ask.title
                    ));
                }
                let new = Fetched {
                    listing: card.id.clone(),
                    name: card.name.clone(),
                    description: card.description.clone(),
                    logo: card.logo.clone(),
                    offer: offer.clone(),
                    source: look.source,
                    contents: look.contents,
                };
                let sources: Vec<_> = card.offers.iter().map(|of| &of.source).collect();
                kit.add_plugin(&new, &look.files, &sources, &Keys::new())?;
                plugins.remove(plugin).map_err(said)
            }
            _ => no("It can’t move."),
        }
    }

    /// Whether the copy here does everything by itself that `look` would do.
    fn is_known(
        self: &Arc<Self>,
        look: &Look,
        plugin: &loft_protocol::AgentPlugin,
        offer: &Offer,
        agent: &HarnessId,
    ) -> bool {
        let mut new = look.contents.clone();
        // (Nothing starts those in a project.)
        new.unusable.clear();
        if !new.does_more_than(&Default::default()) {
            return true;
        }
        let here = self.own_copy(plugin, agent, offer.manifest.clone());
        here.is_ok_and(|here| !new.does_more_than(&here.contents))
    }

    // -- signing in ---------------------------------------------------------

    /// Answered when the person is done, or gave up. Other changes don't
    /// wait for it.
    pub(crate) async fn sign_in_for_agent(
        self: &Arc<Self>,
        agent: HarnessId,
        item: AgentItem,
    ) -> CoreResult<Response> {
        self.check_used(&agent).map_err(|why| refused(why.0))?;
        let seen = self.seen_of(&agent);
        let server = match &item {
            AgentItem::Server { name } => seen.thing(&item).ok().map(|_| name.clone()),
            AgentItem::Plugin { id } => seen.sign_in_of(id).map(str::to_owned),
            _ => None,
        };
        let server = server.ok_or_else(|| refused(GONE))?;
        let is_new = self.see(&agent, |seen| {
            let is_new = !seen.signing_in.contains(&item);
            if is_new {
                seen.signing_in.push(item.clone());
            }
            is_new
        });
        if !is_new {
            return Ok(Response::Ok);
        }
        self.tell_of(&agent);
        let core = self.clone();
        let work = async move {
            // (What is being changed first, but nothing waits for this.)
            drop(core.turn_of(&agent).lock().await);
            let (of, id) = (core.clone(), agent.clone());
            let sign_in = move || {
                let hands = of.hands(&id).ok_or_else(|| Refusal(GONE.into()))?;
                let is_over = || !of.is_used(&id);
                let done = hands.plugins.sign_in(&server, &is_over);
                match done {
                    Err(why) if why.is::<Stopped>() => Ok(false),
                    done => done.map(|()| true).map_err(said),
                }
            };
            let done = aside(sign_in).await;
            // Not over until the server has said so itself.
            core.see(&agent, |seen| seen.wants_servers = true);
            {
                let turn = core.turn_of(&agent);
                let _mine = turn.lock().await;
                core.read_now(&agent, false).await;
            }
            let begun = Instant::now();
            while core.see(&agent, |seen| seen.is_asking) && begun.elapsed() < ASKED {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            core.see(&agent, |seen| seen.signing_in.retain(|one| *one != item));
            core.tell_of(&agent);
            done
        };
        let done = tokio::spawn(work).await.map_err(crate::internal)??;
        match done.map_err(|why| refused(why.0))? {
            true => Ok(Response::Ok),
            false => Err(ErrorBody::new(ErrorCode::Stopped, "It was stopped.")),
        }
    }
}

/// How long a sign-in waits for the servers to say how they are.
const ASKED: Duration = Duration::from_secs(60);
pub(super) const NO_MARKET: &str = "There is no marketplace here.";

/// What another agent had is on now. One that is off there stays off.
fn keep_off(hands: &Hands, came: &[AgentPlugin], theirs: &[AgentPlugin], is_all: bool) -> Said<()> {
    let is_off_there = |plugin: &&AgentPlugin| {
        let mut namesakes = theirs
            .iter()
            .filter(|one| one.slug == plugin.slug)
            .peekable();
        namesakes.peek().is_some() && namesakes.all(|one| !one.is_on)
    };
    let mut still_on = Vec::new();
    let goes_off = |plugin: &&AgentPlugin| is_all || is_off_there(plugin);
    for plugin in came.iter().filter(|plugin| plugin.is_on).filter(goes_off) {
        if hands.plugins.turn(Thing::Plugin(plugin), false).is_err() {
            still_on.push(name_of(plugin));
        }
    }
    match still_on.is_empty() {
        true => Ok(()),
        false => no(format!("{} couldn’t be turned off.", still_on.join(", "))),
    }
}

/// Another one for each other thing that is done.
pub(super) fn mark_of(contents: &Contents) -> String {
    use sha2::Digest as _;
    let all = serde_json::to_vec(contents).unwrap_or_default();
    let mark = sha2::Sha256::digest(all);
    mark[..16]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The folder of a skill, whose SKILL.md may have been picked itself.
fn folder_of(picked: PathBuf) -> PathBuf {
    match picked.file_name().is_some_and(|name| name == "SKILL.md") && picked.is_file() {
        true => picked.parent().map(Path::to_owned).unwrap_or(picked),
        false => picked,
    }
}

/// What the person typed as a server of their own.
fn drafted(name: &str, target: &str) -> Said<OwnServer> {
    let (name, target) = (name.trim(), target.trim());
    if name.is_empty() {
        return no("Give it a name.");
    }
    let mut letters = name.chars();
    let is_good = letters.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && letters.all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if !is_good || name.len() > 100 {
        return no("Use letters, numbers, dashes, dots or underscores in the name.");
    }
    if name == OUR_SERVER {
        return no(format!("There’s already a server called {name}."));
    }
    let is_web = ["http://", "https://"].iter().any(|scheme| {
        let start = target.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    if is_web && target.contains(char::is_whitespace) {
        return no("An address has no spaces in it.");
    }
    let runs = match is_web {
        true => Runs::Web(target.to_owned()),
        false => {
            let line = server_words::split(target, std::env::home_dir().as_deref());
            let line = line.filter(|line| !line.is_empty());
            let why = "Type the command it runs, or its address.";
            Runs::Program(line.ok_or_else(|| Refusal(why.into()))?)
        }
    };
    Ok(OwnServer {
        name: name.to_owned(),
        is_on: true,
        runs,
        keys: Default::default(),
        obstacle: None,
    })
}
