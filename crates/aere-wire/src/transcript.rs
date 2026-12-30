//! Keeping a chat the same on two machines: the host fits a chat under the limits and says what changed since what it last sent;
//! the client applies that. A change only fits the revision before it: when one is missing, [`Chat::apply`] says so and the client
//! asks for the whole chat again.

use crate::{
    Ask, AskedChange, Chat, ChatChange, ChatState, ENDING_ENTRIES, Entry, FileChange, Held,
    MAX_ASK_BYTES, MAX_CHAT_BYTES, MAX_ENDING_BYTES, MAX_ENTRIES, MAX_MEDIA, MAX_TEXT_CHARACTERS,
    MAX_TOOL_CHARACTERS, MAX_TOOLS, MediaName, Question, Tool, clipped, prefix,
};

/// What a client keeps of one chat at most: more than any host of ours sends, so only a broken or hostile one comes to it.
const MAX_KEPT_BYTES: usize = 4 * MAX_CHAT_BYTES;
const MAX_KEPT_ENTRIES: usize = 4 * MAX_ENTRIES;
/// One entry of a chat. With many long steps, only its newest travel.
const MAX_ENTRY_BYTES: usize = 2 * 1024 * 1024;
const MAX_STEPS: usize = 50;
const MAX_SIZES_BYTES: usize = 256 * 1024;
/// Titles, names, addresses of files.
const MAX_NAME_CHARACTERS: usize = 1_000;

impl Chat {
    /// The newest entries that fit, their long texts cut.
    pub fn fitted(&self) -> Chat {
        self.fitted_to(MAX_CHAT_BYTES)
    }

    pub fn fitted_to(&self, max_bytes: usize) -> Chat {
        let mut kept = Vec::new();
        let mut bytes = 0;
        for entry in self.entries.iter().rev().take(MAX_ENTRIES) {
            let entry = entry.fitted();
            bytes += entry.rough_bytes();
            if bytes > max_bytes && !kept.is_empty() {
                break;
            }
            kept.push(entry);
        }
        kept.reverse();
        Chat {
            id: self.id,
            project: self.project,
            stream: self.stream.clone(),
            revision: self.revision,
            state: self.state.fitted(),
            is_cut: self.is_cut || kept.len() < self.entries.len(),
            entries: kept,
            hidden: self.hidden,
            // Without them a phone shows its pictures a moment later.
            sizes: self.sizes.clone().filter(|sizes| {
                sizes
                    .iter()
                    .map(|(name, size)| 10 + written(name) + 25 * size.len())
                    .sum::<usize>()
                    <= MAX_SIZES_BYTES
            }),
        }
    }

    /// As it came, held to what this side keeps. The changes that follow count from the host's first entry: what is left out here is counted.
    pub fn received(&self) -> Chat {
        let mut kept = Vec::new();
        let mut bytes = 0;
        for entry in self.entries.iter().rev().take(MAX_KEPT_ENTRIES) {
            let entry = entry.fitted();
            bytes += entry.rough_bytes();
            if bytes > MAX_KEPT_BYTES && !kept.is_empty() {
                break;
            }
            kept.push(entry);
        }
        kept.reverse();
        let gone = i64::try_from(self.entries.len() - kept.len()).unwrap_or(0);
        let hidden = self.hidden.unwrap_or(0).max(0).saturating_add(gone);
        Chat {
            hidden: (hidden > 0).then_some(hidden),
            is_cut: self.is_cut || gone > 0,
            entries: kept,
            ..self.without_entries()
        }
    }

    /// All but its entries, held to the limits.
    fn without_entries(&self) -> Chat {
        let empty = Chat {
            entries: Vec::new(),
            id: self.id,
            project: self.project,
            stream: self.stream.clone(),
            revision: self.revision,
            state: self.state.clone(),
            is_cut: self.is_cut,
            hidden: None,
            sizes: self.sizes.clone(),
        };
        empty.fitted()
    }

    /// Only the newest `most` entries, for a phone. The host's changes still fit it: [`Chat::apply`] knows how many are missing.
    /// Fewer where they are long; the more is asked for, the longer it may be, so that asking for more always gives more.
    pub fn ending(&self, most: i64) -> Chat {
        // The number comes from the other device.
        let most = most.clamp(1, 10_000) as usize;
        let max_bytes = MAX_CHAT_BYTES.min(MAX_ENDING_BYTES * (most / ENDING_ENTRIES).max(1));
        let (mut count, mut bytes) = (0, 0);
        for entry in self.entries.iter().rev().take(most) {
            bytes += entry.rough_bytes();
            if bytes > max_bytes && count > 0 {
                break;
            }
            count += 1;
        }
        let hidden = self.entries.len() - count;
        if hidden == 0 {
            return self.clone();
        }
        Chat {
            id: self.id,
            project: self.project,
            stream: self.stream.clone(),
            revision: self.revision,
            state: self.state.clone(),
            entries: self.entries[hidden..].to_vec(),
            is_cut: self.is_cut,
            hidden: Some(hidden as i64),
            sizes: self.sizes.clone(),
        }
    }

    /// What turns `self` into `next` (both fitted). `None`: nothing changed. `next.revision` is ignored: a change is always the
    /// next revision.
    pub fn change(&self, next: &Chat) -> Option<ChatChange> {
        let mut change = ChatChange::new(self.id, self.revision.saturating_add(1));
        let mut changed = false;
        if next.state != self.state {
            change.state = Some(next.state.clone());
            changed = true;
        }
        if next.is_cut != self.is_cut {
            change.is_cut = Some(next.is_cut);
            changed = true;
        }

        // Entries leave only from the front (a long chat is trimmed); anything else is sent again from where it differs.
        let dropped = next
            .entries
            .first()
            .and_then(|first| self.entries.iter().position(|entry| entry.id == first.id))
            .unwrap_or(self.entries.len());
        if dropped > 0 {
            change.dropped = Some(dropped as i64);
            changed = true;
        }
        let old = &self.entries[dropped..];
        let same = old
            .iter()
            .zip(&next.entries)
            .take_while(|(a, b)| a == b)
            .count();
        if same == old.len() && same == next.entries.len() {
            return changed.then_some(change);
        }
        let grew = match (old.last(), next.entries.last()) {
            (Some(last), Some(new)) if old.len() == next.entries.len() && same == old.len() - 1 => {
                last.growth(new)
            }
            _ => None,
        };
        if let Some(grew) = grew {
            change.grew = Some(grew.to_owned());
        } else {
            change.from = Some(same as i64);
            change.entries = Some(next.entries[same..].to_vec());
        }
        Some(change)
    }

    /// False: it doesn't fit (a change is missing), and nothing was changed.
    #[must_use = "a change that doesn't fit means that the whole chat is needed"]
    pub fn apply(&mut self, change: &ChatChange) -> bool {
        if change.chat != self.id || self.revision.checked_add(1) != Some(change.revision) {
            return false;
        }
        // The host counts from its first entry, also where this side has only the end. All these numbers come from the other
        // side: first see that they fit, then change something.
        let mut hidden = usize::try_from(self.hidden.unwrap_or(0)).unwrap_or(0);
        let mut start = 0;
        let mut end = self.entries.len();
        let within = |number: i64, hidden: usize, count: usize| {
            usize::try_from(number)
                .ok()
                .filter(|number| *number <= hidden.saturating_add(count))
        };
        if let Some(dropped) = change.dropped {
            let Some(dropped) = within(dropped, hidden, end) else {
                return false;
            };
            start = dropped.saturating_sub(hidden);
            hidden = hidden.saturating_sub(dropped);
        }
        if let Some(from) = change.from {
            let Some(from) = within(from, hidden, end - start) else {
                return false;
            };
            end = start + from.saturating_sub(hidden);
            hidden = hidden.min(from);
        }
        let more = if change.from.is_some() {
            change.entries.as_deref().unwrap_or_default()
        } else {
            &[]
        };
        if change.grew.is_some() && end == start && more.is_empty() {
            return false;
        }
        // A host that lets a chat grow without end is broken, or wants this machine's memory.
        let kept = &self.entries[start..end];
        let last = more
            .last()
            .or(kept.last())
            .map_or(0, |last| last.text.len());
        if change
            .grew
            .as_ref()
            .is_some_and(|grew| last + grew.len() > MAX_ENTRY_BYTES)
            || !more.is_empty()
                && (kept.len() + more.len() > MAX_KEPT_ENTRIES
                    || kept
                        .iter()
                        .chain(more)
                        .map(Entry::rough_bytes)
                        .sum::<usize>()
                        > MAX_KEPT_BYTES)
        {
            return false;
        }

        self.entries.truncate(end);
        self.entries.drain(..start);
        self.entries.extend_from_slice(more);
        if let (Some(grew), Some(last)) = (&change.grew, self.entries.last_mut()) {
            last.text.push_str(grew);
        }
        if self.hidden.is_some() {
            self.hidden = (hidden > 0).then_some(hidden as i64);
        }
        if let Some(state) = &change.state {
            self.state = state.clone();
        }
        if let Some(is_cut) = change.is_cut {
            self.is_cut = is_cut;
        }
        self.revision = change.revision;
        true
    }
}

impl ChatChange {
    /// What is new in it held to the limits, as [`Chat::fitted`] holds a whole chat.
    pub fn fitted(&self) -> ChatChange {
        ChatChange {
            state: self.state.as_ref().map(ChatState::fitted),
            entries: (self.entries.as_ref())
                .map(|entries| entries.iter().map(Entry::fitted).collect()),
            ..self.clone()
        }
    }

    /// About how much of a line it takes.
    pub(crate) fn rough_bytes(&self) -> usize {
        let mut bytes = 120 + self.grew.as_ref().map_or(0, String::len);
        bytes += self
            .entries
            .iter()
            .flatten()
            .map(Entry::rough_bytes)
            .sum::<usize>();
        if let Some(state) = &self.state {
            bytes += 200 + state.ask.as_ref().map_or(0, Ask::rough_bytes);
            bytes += state
                .waiting
                .iter()
                .map(|text| written(text))
                .sum::<usize>();
            bytes += state
                .steps
                .iter()
                .flatten()
                .map(|step| 30 + written(&step.text))
                .sum::<usize>();
        }
        bytes
    }
}

impl Entry {
    /// The text `next` has more than this entry, when that is all that differs.
    fn growth<'a>(&self, next: &'a Entry) -> Option<&'a str> {
        let more = next
            .text
            .strip_prefix(self.text.as_str())
            .filter(|more| !more.is_empty())?;
        // Named one by one, so that a new field can't be forgotten here.
        let Entry {
            kind,
            id,
            text: _,
            from,
            folds_answer,
            context,
            files,
            media,
            is_streaming,
            is_problem,
            is_on_card,
            activity,
            card,
        } = self;
        let same = *kind == next.kind
            && *id == next.id
            && *from == next.from
            && *folds_answer == next.folds_answer
            && *context == next.context
            && *files == next.files
            && *media == next.media
            && *is_streaming == next.is_streaming
            && *is_problem == next.is_problem
            && *is_on_card == next.is_on_card
            && *activity == next.activity
            && *card == next.card;
        same.then_some(more)
    }

    /// With its long texts cut, as it travels.
    pub fn fitted(&self) -> Entry {
        let mut entry = self.clone();
        cut(&mut entry.text, MAX_TEXT_CHARACTERS);
        cut_some(&mut entry.from, MAX_NAME_CHARACTERS);
        cut_some(&mut entry.context, MAX_TOOL_CHARACTERS);
        if let Some(files) = &mut entry.files {
            files.truncate(MAX_MEDIA);
            files
                .iter_mut()
                .for_each(|file| cut(file, MAX_NAME_CHARACTERS));
        }
        if let Some(activity) = &mut entry.activity {
            cut(&mut activity.thought, MAX_TOOL_CHARACTERS);
            // The newest that fit; the others are counted.
            let mut bytes = 0;
            let mut kept = 0;
            for tool in activity.tools.iter_mut().rev().take(MAX_TOOLS) {
                tool.fit();
                bytes += tool.rough_bytes();
                if bytes > MAX_ENTRY_BYTES && kept > 0 {
                    break;
                }
                kept += 1;
            }
            let gone = activity.tools.len() - kept;
            activity.tools.drain(..gone);
            activity.dropped = activity.dropped.saturating_add(gone as i64);
        }
        fit_media(&mut entry.media);
        // A card is JSON: half of one is none. The words in `text` stay.
        if entry
            .card
            .as_ref()
            .is_some_and(|card| card.len() > MAX_TEXT_CHARACTERS)
        {
            entry.card = None;
        }
        entry
    }

    /// About how much of a line it takes.
    pub fn rough_bytes(&self) -> usize {
        let mut bytes = 80
            + written(&self.text)
            + length(&self.card)
            + length(&self.context)
            + length(&self.from);
        bytes += self
            .files
            .iter()
            .flatten()
            .map(|file| written(file) + 4)
            .sum::<usize>();
        bytes += media_bytes(&self.media);
        if let Some(activity) = &self.activity {
            bytes += written(&activity.thought)
                + activity.tools.iter().map(Tool::rough_bytes).sum::<usize>();
        }
        bytes
    }
}

impl Tool {
    fn fit(&mut self) {
        for name in [
            &mut self.id,
            &mut self.kind,
            &mut self.status,
            &mut self.title,
        ] {
            cut(name, MAX_NAME_CHARACTERS);
        }
        cut_some(&mut self.words, 300);
        cut_some(&mut self.summary, MAX_TOOL_CHARACTERS);
        cut_some(&mut self.input, MAX_TOOL_CHARACTERS);
        cut_some(&mut self.detail, MAX_TOOL_CHARACTERS);
        cut_some(&mut self.output, MAX_TOOL_CHARACTERS);
        cut_some(&mut self.plan, MAX_TEXT_CHARACTERS);
        if let Some(paths) = &mut self.paths {
            paths.truncate(20);
            paths
                .iter_mut()
                .for_each(|path| cut(path, MAX_NAME_CHARACTERS));
        }
        fit_media(&mut self.media);
        if let Some(changes) = &mut self.changes {
            changes.truncate(8);
            for FileChange { path, old, new, .. } in changes {
                cut(path, MAX_NAME_CHARACTERS);
                cut_some(old, MAX_TOOL_CHARACTERS);
                cut(new, MAX_TOOL_CHARACTERS);
            }
        }
    }

    pub(crate) fn rough_bytes(&self) -> usize {
        let mut bytes = 120
            + [&self.id, &self.kind, &self.status, &self.title]
                .map(|name| written(name))
                .iter()
                .sum::<usize>();
        bytes += [
            &self.words,
            &self.detail,
            &self.output,
            &self.summary,
            &self.input,
            &self.plan,
        ]
        .map(length)
        .iter()
        .sum::<usize>();
        bytes += self
            .paths
            .iter()
            .flatten()
            .map(|path| written(path) + 4)
            .sum::<usize>();
        bytes += media_bytes(&self.media);
        for change in self.changes.iter().flatten() {
            bytes += 60 + written(&change.path) + length(&change.old) + written(&change.new);
        }
        bytes
    }
}

impl ChatState {
    pub(crate) fn fitted(&self) -> ChatState {
        let mut state = self.clone();
        for name in [
            &mut state.title,
            &mut state.agent,
            &mut state.agent_name,
            &mut state.status,
            &mut state.line,
        ] {
            cut(name, MAX_NAME_CHARACTERS);
        }
        cut_some(&mut state.closed, MAX_NAME_CHARACTERS);
        cut_some(&mut state.folder, MAX_NAME_CHARACTERS);
        if let Some(steps) = &mut state.steps {
            steps.truncate(MAX_STEPS);
            steps.iter_mut().for_each(|step| cut(&mut step.text, 200));
        }
        state.waiting = self
            .waiting
            .iter()
            .take(20)
            .map(|text| in_line(text))
            .collect();
        state.held = self.held.as_ref().map(|held| {
            let one = |(text, one): (&String, &Option<Held>)| {
                one.as_ref().map(|one| Held {
                    id: one.id,
                    has_more: (one.has_more == Some(true) || in_line(text) != *text)
                        .then_some(true),
                    files: one
                        .files
                        .as_ref()
                        .map(|files| files.iter().take(MAX_MEDIA).copied().collect()),
                })
            };
            self.waiting.iter().zip(held).take(20).map(one).collect()
        });
        if let Some(ask) = &mut state.ask {
            ask.fit();
        }
        state
    }
}

impl Ask {
    /// As it travels. A host goes by what is left of it: nobody says yes to what they weren't shown.
    pub fn fit(&mut self) {
        // What is asked is never cut: a permission is answered on what it shows. Its long output isn't part of the question.
        cut_some(&mut self.tool.output, MAX_TOOL_CHARACTERS);
        // Too long to send whole: then it can only be answered where all of it can be read.
        if self.rough_bytes() > MAX_ASK_BYTES {
            self.tool.fit();
            self.tool.paths = None;
            self.tool.changes = None;
            self.tool.input = None;
            self.tool.plan = None;
            self.tool.media = None;
            self.question = None;
            self.tool.is_cut = Some(true);
            self.tool.detail =
                Some("This is too long to show here. Read and answer it on that Mac.".into());
            self.options.clear();
        }
    }

    fn rough_bytes(&self) -> usize {
        // `id` and `form` are the host's own, but a host may pass an agent's on.
        let names = written(&self.id) + length(&self.form);
        let options = self
            .options
            .iter()
            .map(|one| 40 + written(&one.id) + written(&one.name) + written(&one.kind));
        names
            + self.tool.rough_bytes()
            + options.sum::<usize>()
            + self.question.as_ref().map_or(0, Question::rough_bytes)
    }
}

impl Question {
    fn rough_bytes(&self) -> usize {
        let mut bytes = 200 + written(&self.text) + length(&self.header) + length(&self.source);
        bytes += self
            .options
            .iter()
            .map(|one| 30 + written(&one.label) + length(&one.detail))
            .sum::<usize>();
        let change = self.change.iter().flat_map(AskedChange::texts);
        bytes += change.map(|text| 30 + written(text)).sum::<usize>();
        bytes
            + self
                .earlier_answer
                .iter()
                .flatten()
                .map(|word| 4 + written(word))
                .sum::<usize>()
    }
}

/// What [`ChatState::waiting`] says of a message.
fn in_line(text: &str) -> String {
    clipped(text, MAX_TOOL_CHARACTERS)
}

fn cut(text: &mut String, limit: usize) {
    // A character has at least one byte.
    if text.len() > limit {
        *text = clipped(text, limit);
    }
}

fn cut_some(text: &mut Option<String>, limit: usize) {
    if let Some(text) = text {
        cut(text, limit);
    }
}

fn length(text: &Option<String>) -> usize {
    text.as_ref().map_or(0, |text| written(text))
}

/// How long `text` is on the line: JSON writes a control character as six bytes, a quote as two.
fn written(text: &str) -> usize {
    let more = |byte: u8| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' => 1,
        0..0x20 => 5,
        _ => 0,
    };
    text.len() + text.bytes().map(more).sum::<usize>()
}

fn fit_media(media: &mut Option<Vec<MediaName>>) {
    if let Some(media) = media {
        // Half an address leads nowhere.
        media.retain(|one| one.target.len() <= 4_096);
        media.truncate(MAX_MEDIA);
        for one in media {
            let end = prefix(&one.words, 300).len();
            one.words.truncate(end);
        }
    }
}

fn media_bytes(media: &Option<Vec<MediaName>>) -> usize {
    media
        .iter()
        .flatten()
        .map(|one| 30 + written(&one.target) + written(&one.words))
        .sum()
}
