// Added for Aere Agents.
//! A document the person types in while its agent may be writing it too: both changes as one text, piece by piece (a paragraph, an item, a row, a
//! code block). Where both changed the same piece the person's stands, and what they took out stays out. (aere-browser's `ArtifactDoc.swift`.)

use std::collections::{HashMap, HashSet, VecDeque};
use std::ops::Range;

/// How much comparing one joining may cost. Any real document is far below it; of what is left over then, nothing is taken for the same.
const COMPARES: usize = 20_000_000;

/// `mine` is the person's text, made from `base`; `theirs` is what is stored now.
pub fn merged(base: &str, mine: &str, theirs: &str) -> String {
    if theirs == base || theirs == mine {
        return mine.to_owned();
    }
    if mine == base {
        return theirs.to_owned();
    }
    // (By "\n" alone, so that other line ends stay.)
    let lines = |text: &str| text.split('\n').map(str::to_owned).collect::<Vec<_>>();
    let (person, agent) = (lines(mine), lines(theirs));
    let ends_so = |lines: &[String]| {
        lines.len() > 1
            && lines[..lines.len() - 1]
                .iter()
                .all(|line| line.ends_with('\r'))
    };
    let has_returns = ends_so(&person) && ends_so(&agent);
    let mut left = COMPARES;
    let (old, person, agent) = (
        Text::read(lines(base)),
        Text::read(person),
        Text::read(agent),
    );
    let mut out = joined(&old, &person, &agent, &mut left);
    // (The last line of a file has no end of its own, and may not be the last one any more.)
    if has_returns {
        let last = out.len().saturating_sub(1);
        for (at, line) in out.iter_mut().enumerate() {
            line.truncate(line.trim_end_matches('\r').len());
            if at < last {
                line.push('\r');
            }
        }
    }
    out.join("\n")
}

/// A piece in the joined text, and where it stood in the three others.
struct Placed {
    piece: Piece,
    old: Option<usize>,
    person: Option<usize>,
    agent: Option<usize>,
    /// Of a new one: the pieces of the old text it stands for (none: it was only added there).
    gap: Range<usize>,
}

/// The pieces of the joined text, while it is made.
#[derive(Default)]
struct Joined {
    out: Vec<Placed>,
    by_person: Vec<Placed>,
    by_agent: Vec<Placed>,
    /// The pieces the person changed or took out, and for which the agent wrote something else: that isn't said beside theirs.
    replaced: Vec<usize>,
}

impl Joined {
    /// What both wrote anew before the piece they still share: the person's first, but not before what the agent wrote further up.
    fn join(&mut self) {
        let person = std::mem::take(&mut self.by_person);
        // (Both are in the order of the old text: each piece that was replaced takes the first one left that stands for it.)
        let mut replaced = std::mem::take(&mut self.replaced).into_iter().peekable();
        let mut agent: VecDeque<Placed> = std::mem::take(&mut self.by_agent)
            .into_iter()
            .filter(|one| {
                while replaced.next_if(|index| *index < one.gap.start).is_some() {}
                replaced.next_if(|index| one.gap.contains(index)).is_none()
            })
            .collect();
        let is_same = agent.len() == person.len()
            && (agent.iter().zip(&person))
                .all(|(one, other)| one.piece.lines() == other.piece.lines());
        if is_same {
            agent.clear();
        }
        for piece in person {
            let is_above =
                |one: &mut Placed| one.gap.start < piece.gap.start && one.gap.end <= piece.gap.end;
            while let Some(above) = agent.pop_front_if(is_above) {
                self.out.push(above);
            }
            self.out.push(piece);
        }
        self.out.extend(agent);
    }
}

fn joined(old: &Text, person: &Text, agent: &Text, left: &mut usize) -> Vec<String> {
    let (in_person, anew_by_person) = places(old, person, left);
    let (in_agent, anew_by_agent) = places(old, agent, left);
    let mut all = Joined::default();
    let (mut p, mut a) = (0, 0);
    // (Where what each of them wrote since begins to stand for something: after the last piece they still have.)
    let (mut from_person, mut from_agent) = (0, 0);
    // Before the piece `index` of the old text.
    let mut take_new =
        |all: &mut Joined, index: usize, to_person: Option<usize>, to_agent: Option<usize>| {
            if let Some(to) = to_person {
                all.by_person.extend((p..to).map(|at| Placed {
                    piece: person.pieces[at].clone(),
                    old: None,
                    person: Some(at),
                    agent: None,
                    gap: from_person..index,
                }));
                (p, from_person) = (to + 1, index + 1);
            }
            if let Some(to) = to_agent {
                all.by_agent.extend((a..to).map(|at| Placed {
                    piece: agent.pieces[at].clone(),
                    old: None,
                    person: None,
                    agent: Some(at),
                    gap: from_agent..index,
                }));
                (a, from_agent) = (to + 1, index + 1);
            }
        };
    for (index, piece) in old.pieces.iter().enumerate() {
        take_new(&mut all, index, in_person[index], in_agent[index]);
        let here = in_person[index].map(|at| &person.pieces[at]);
        let there = in_agent[index].map(|at| &agent.pieces[at]);
        match (here, there) {
            (Some(here), Some(there)) => {
                all.join();
                // (One written anew only stands where that one did: nothing of the two is mixed.)
                let is_anew = anew_by_person.contains(&index) || anew_by_agent.contains(&index);
                let both = match is_anew {
                    false => piece.with(here, there, left),
                    true if here.says_the_same(piece) => there.clone(),
                    true => here.clone(),
                };
                all.out.push(Placed {
                    piece: both,
                    old: Some(index),
                    person: in_person[index],
                    agent: in_agent[index],
                    gap: 0..0,
                });
            }
            (Some(here), None) if !here.says_the_same(piece) => {
                all.join();
                all.out.push(Placed {
                    piece: here.clone(),
                    old: Some(index),
                    person: in_person[index],
                    agent: None,
                    gap: 0..0,
                });
                all.replaced = vec![index];
            }
            (None, None) => all.replaced.push(index),
            _ => {}
        }
    }
    take_new(
        &mut all,
        old.pieces.len(),
        Some(person.pieces.len()),
        Some(agent.pieces.len()),
    );
    all.join();
    let mut out = all.out;
    if let Some(first) = out.first_mut() {
        first.piece.before =
            (person.pieces.first()).map_or_else(Vec::new, |first| first.before.clone());
    }
    // What stands before a piece is as on the side where the one before it is the same. A piece that is new on one side only may stand right
    // behind one that had nothing after it. Items of a list and rows of a table stay together, and so does what always did.
    for index in 1..out.len() {
        let (last, next) = (&out[index - 1], &out[index]);
        let follows = |one: Option<usize>, other: Option<usize>| match (one, other) {
            (Some(one), Some(other)) if one + 1 == other => Some(other),
            _ => None,
        };
        let before = match (
            follows(last.person, next.person),
            follows(last.agent, next.agent),
        ) {
            (Some(_), Some(_)) => continue,
            (Some(at), None) => person.pieces[at].before.clone(),
            (None, Some(at)) => agent.pieces[at].before.clone(),
            (None, None) => {
                if !next.piece.before.is_empty() || (last.piece.is_row && next.piece.is_row) {
                    continue;
                }
                if let (Some(from), Some(to)) = (last.old, next.old)
                    && from < to
                    && (old.pieces[from + 1..=to].iter()).all(|piece| piece.before.is_empty())
                {
                    continue;
                }
                vec![String::new()]
            }
        };
        out[index].piece.before = before;
    }
    let end = if person.end == old.end {
        &agent.end
    } else {
        &person.end
    };
    let lines = out.into_iter().flat_map(|placed| {
        let lines = placed.piece.lines();
        placed.piece.before.into_iter().chain(lines)
    });
    lines.chain(end.iter().cloned()).collect()
}

// Pieces.

#[derive(Clone, Copy, PartialEq, Eq)]
enum What {
    /// A paragraph, a heading, a rule.
    Plain,
    /// Of a list or a quote, whose lines follow each other.
    Row,
    /// Of a table.
    Table,
    /// Code: every space counts.
    Exact,
}

#[derive(Clone)]
struct Piece {
    /// What stands before the words: the spaces and the dot, number or signs.
    mark: String,
    tick: String,
    body: Vec<String>,
    /// The empty lines before it.
    before: Vec<String>,
    is_row: bool,
    is_exact: bool,
    /// What it says, however it is spaced and broken into lines.
    key: String,
}

impl Piece {
    fn new(mut body: Vec<String>, before: Vec<String>, what: What) -> Self {
        let mark = match what {
            What::Row => item_mark(&body[0]).unwrap_or(0),
            What::Plain => heading(&body[0]),
            What::Table | What::Exact => 0,
        };
        let mark: String = body[0].drain(..mark).collect();
        let mut tick = String::new();
        let is_ticked = |line: &str| {
            let mut signs = line.chars();
            signs.next() == Some('[')
                && matches!(signs.next(), Some(' ' | 'x' | 'X'))
                && signs.as_str().starts_with("] ")
        };
        if what == What::Row && is_ticked(&body[0]) {
            tick = body[0].drain(..4).collect();
        }
        let key = if what == What::Exact {
            let lines: Vec<_> = (body.iter())
                .map(|line| line.strip_suffix('\r').unwrap_or(line))
                .collect();
            lines.join("\n")
        } else {
            said(&body, what == What::Table)
        };
        Self {
            mark,
            tick,
            body,
            before,
            is_row: matches!(what, What::Row | What::Table),
            is_exact: what == What::Exact,
            key,
        }
    }

    /// One line as it is, for joining what stands inside a piece.
    fn line(line: &str) -> Self {
        Self {
            mark: String::new(),
            tick: String::new(),
            body: vec![line.to_owned()],
            before: Vec::new(),
            is_row: true,
            is_exact: true,
            key: line.to_owned(),
        }
    }

    fn lines(&self) -> Vec<String> {
        let first = format!("{}{}{}", self.mark, self.tick, self.body[0]);
        std::iter::once(first)
            .chain(self.body[1..].iter().cloned())
            .collect()
    }

    /// Which mark, not which number or how far in.
    fn kind(&self) -> String {
        let kind: String = self.mark.chars().filter(|c| !c.is_whitespace()).collect();
        match kind.chars().next() {
            Some(first) if first.is_numeric() => "1".to_owned(),
            _ => kind,
        }
    }

    fn is_ticked(&self) -> Option<bool> {
        (!self.tick.is_empty()).then(|| !self.tick.starts_with("[ "))
    }

    /// Text, a row or code, both.
    fn is_like(&self, other: &Self) -> bool {
        self.is_row == other.is_row && self.is_exact == other.is_exact
    }

    fn says_the_same(&self, other: &Self) -> bool {
        self.key == other.key
            && self.is_ticked() == other.is_ticked()
            && self.kind() == other.kind()
    }

    /// What both made of this one.
    fn with(&self, here: &Self, there: &Self, left: &mut usize) -> Self {
        let mut out = here.clone();
        if here.mark == self.mark || (here.kind() == self.kind() && there.kind() != self.kind()) {
            out.mark.clone_from(&there.mark);
        }
        if here.is_ticked() == self.is_ticked() {
            out.tick.clone_from(&there.tick);
        }
        if here.before == self.before {
            out.before.clone_from(&there.before);
        }
        if here.key == self.key {
            if there.key != self.key || here.body == self.body {
                out.body.clone_from(&there.body);
            }
        } else if there.key != self.key
            && here.key != there.key
            && let Some(both) = self.inside(here, there, left)
        {
            out.body = both;
        }
        out
    }

    /// Both changed it: line by line, if each left most of its lines.
    fn inside(&self, here: &Self, there: &Self, left: &mut usize) -> Option<Vec<String>> {
        if [self, here, there].iter().any(|one| one.body.len() < 2) {
            return None;
        }
        let lines: HashSet<_> = self.body.iter().collect();
        let left_most = |one: &Self| {
            let same = one.body.iter().filter(|line| lines.contains(line)).count();
            same * 2 >= self.body.len().max(one.body.len())
        };
        if !left_most(here) || !left_most(there) {
            return None;
        }
        let out = joined(
            &Text::of(&self.body),
            &Text::of(&here.body),
            &Text::of(&there.body),
            left,
        );
        // (A piece has a first line, whatever became of it.)
        (!out.is_empty()).then_some(out)
    }
}

/// What the lines of a piece say.
fn said(body: &[String], is_table: bool) -> String {
    let words: Vec<_> = body
        .iter()
        .flat_map(|line| line.split_whitespace())
        .collect();
    let mut words = words.join(" ");
    if is_table {
        words = words.replace(" |", "|").replace("| ", "|");
        if words.chars().all(|c| "|:- ".contains(c)) {
            while words.contains("----") {
                words = words.replace("----", "---");
            }
        }
        if words.starts_with('|') {
            words.remove(0);
        }
        if words.ends_with('|') && !words.ends_with("\\|") {
            words.pop();
        }
    }
    words
}

/// How long "## " at a line's start is.
fn heading(line: &str) -> usize {
    let signs = line.bytes().take_while(|c| *c == b'#').count();
    if (1..=6).contains(&signs) && line[signs..].starts_with(' ') {
        signs + 1
    } else {
        0
    }
}

/// How long "  - " or "12. " at a line's start is.
fn item_mark(line: &str) -> Option<usize> {
    let rest = line.trim_start_matches([' ', '\t']);
    let spaces = line.len() - rest.len();
    if rest.starts_with(['-', '*', '+']) {
        return rest[1..].starts_with(' ').then_some(spaces + 2);
    }
    let after = rest.trim_start_matches(char::is_numeric);
    let digits = rest.len() - after.len();
    let is_number = (1..=9).contains(&rest[..digits].chars().count());
    (is_number && (after.starts_with(". ") || after.starts_with(") ")))
        .then_some(spaces + digits + 2)
}

/// "```" at a line's start: the sign, and how many.
fn fence(line: &str) -> Option<(char, usize)> {
    let sign = line
        .chars()
        .next()
        .filter(|sign| matches!(sign, '`' | '~'))?;
    let after = line.trim_start_matches(sign);
    let count = line.len() - after.len();
    (count >= 3 && !(sign == '`' && after.contains('`'))).then_some((sign, count))
}

fn is_rule(line: &str) -> bool {
    let mut signs = line.chars().filter(|c| *c != ' ');
    let Some(first) = signs.next().filter(|sign| "-*_".contains(*sign)) else {
        return false;
    };
    signs.clone().count() >= 2 && signs.all(|sign| sign == first)
}

/// A text in pieces.
struct Text {
    pieces: Vec<Piece>,
    /// The empty lines at its end.
    end: Vec<String>,
}

impl Text {
    fn of(lines: &[String]) -> Self {
        Self {
            pieces: lines.iter().map(|line| Piece::line(line)).collect(),
            end: Vec::new(),
        }
    }

    fn read(lines: Vec<String>) -> Self {
        let trimmed: Vec<_> = lines.iter().map(|line| line.trim()).collect();
        let is_separator = |at: usize| {
            trimmed.get(at).is_some_and(|line| {
                line.contains('-') && line.contains('|') && line.chars().all(|c| "|:- ".contains(c))
            })
        };
        let starts_anew = |at: usize| {
            let line = trimmed[at];
            line.is_empty()
                || fence(line).is_some()
                || heading(line) > 0
                || is_rule(line)
                || item_mark(&lines[at]).is_some()
                || line.starts_with(['>', '|'])
                || (line.contains('|') && is_separator(at + 1))
        };
        let (mut pieces, mut end) = (Vec::new(), Vec::new());
        let (mut at, mut is_in_table) = (0, false);
        while at < lines.len() {
            let (line, begins) = (trimmed[at], at);
            at += 1;
            if line.is_empty() {
                end.push(lines[begins].clone());
                is_in_table = false;
                continue;
            }
            let was_in_table = std::mem::take(&mut is_in_table);
            let what = if let Some((sign, count)) = fence(line) {
                while at < lines.len() {
                    at += 1;
                    let line = trimmed[at - 1];
                    if fence(line).is_some_and(|(closes, by)| {
                        closes == sign && by >= count && line.len() == by
                    }) {
                        break;
                    }
                }
                What::Exact
            } else if heading(line) > 0 || is_rule(line) {
                What::Plain
            } else if line.contains('|')
                && (was_in_table || line.starts_with('|') || is_separator(at))
            {
                is_in_table = true;
                What::Table
            } else if line.starts_with('>') {
                while at < lines.len() && (trimmed[at].starts_with('>') || !starts_anew(at)) {
                    at += 1;
                }
                What::Row
            } else {
                while at < lines.len() && !starts_anew(at) {
                    at += 1;
                }
                match item_mark(&lines[begins]) {
                    Some(_) => What::Row,
                    None => What::Plain,
                }
            };
            let body = lines[begins..at].to_vec();
            pieces.push(Piece::new(body, std::mem::take(&mut end), what));
        }
        Self { pieces, end }
    }
}

// What became of each piece.

/// Where each piece of `old` is in `new`, reworded or not; `None`: it isn't there any more. And those that are only by their place, by no
/// word.
fn places(old: &Text, new: &Text, left: &mut usize) -> (Vec<Option<usize>>, HashSet<usize>) {
    let mut ids = HashMap::new();
    let mut numbered = |pieces: &[Piece]| -> Vec<usize> {
        let id = |piece: &Piece| {
            let next = ids.len();
            *ids.entry(piece.key.clone()).or_insert(next)
        };
        pieces.iter().map(id).collect()
    };
    let (from, to) = (numbered(&old.pieces), numbered(&new.pieces));
    let mut finding = Finding {
        places: vec![None; from.len()],
        old,
        new,
        words: HashMap::new(),
        from,
        to,
        left,
    };
    // (Not by calling itself: a text made for that could go down without end.)
    let mut open = vec![(0..old.pieces.len(), 0..new.pieces.len(), false)];
    while let Some((o, n, is_last)) = open.pop() {
        finding.matches(o, n, is_last, &mut open);
    }
    let mut places = finding.places;
    // As many as before between two that stayed: those were written anew, one for one.
    let mut anew = HashSet::new();
    let (mut o, mut n) = (0, 0);
    let stayed = places.iter().enumerate();
    let stayed: Vec<_> = stayed.filter_map(|(at, to)| Some((at, (*to)?))).collect();
    for (next, to) in stayed
        .into_iter()
        .chain([(old.pieces.len(), new.pieces.len())])
    {
        if next - o == to - n {
            for (o, n) in (o..next).zip(n..to) {
                if old.pieces[o].is_like(&new.pieces[n]) {
                    places[o] = Some(n);
                    anew.insert(o);
                }
            }
        }
        (o, n) = (next + 1, to + 1);
    }
    (places, anew)
}

type Open = (Range<usize>, Range<usize>, bool);

struct Finding<'a> {
    old: &'a Text,
    new: &'a Text,
    from: Vec<usize>,
    to: Vec<usize>,
    words: HashMap<String, usize>,
    places: Vec<Option<usize>>,
    left: &'a mut usize,
}

impl Finding<'_> {
    /// Whether `cost` is still there to be spent.
    fn spends(&mut self, cost: usize) -> bool {
        let is_there = cost <= *self.left;
        *self.left = self.left.saturating_sub(cost);
        is_there
    }

    /// First what says the same: at both ends, then what stands there only once on each side, in the longest order they share.
    /// (`is_last`: the second "End." is that of the other text.)
    fn matches(
        &mut self,
        mut o: Range<usize>,
        mut n: Range<usize>,
        is_last: bool,
        open: &mut Vec<Open>,
    ) {
        while !o.is_empty() && !n.is_empty() && self.from[o.start] == self.to[n.start] {
            self.places[o.start] = Some(n.start);
            (o.start, n.start) = (o.start + 1, n.start + 1);
        }
        while !o.is_empty() && !n.is_empty() && self.from[o.end - 1] == self.to[n.end - 1] {
            (o.end, n.end) = (o.end - 1, n.end - 1);
            self.places[o.end] = Some(n.end);
        }
        if o.is_empty() || n.is_empty() || !self.spends(o.len() + n.len()) {
            return;
        }
        let once = |range: Range<usize>, ids: &[usize]| {
            let (mut seen, mut found) = (HashMap::new(), HashMap::new());
            for at in range {
                let count = seen.entry(ids[at]).or_insert(0);
                *count += 1;
                found.insert((ids[at], if is_last { *count } else { 1 }), at);
            }
            if !is_last {
                found.retain(|(id, _), _| seen[id] == 1);
            }
            found
        };
        let there = once(n.clone(), &self.to);
        let mut pairs: Vec<_> = once(o.clone(), &self.from)
            .into_iter()
            .filter_map(|(key, at)| Some((at, *there.get(&key)?)))
            .collect();
        pairs.sort_unstable();
        let kept = longest_order(&pairs);
        if kept.is_empty() {
            if o.len().saturating_mul(n.len()) <= 250_000 {
                self.reworded(o, n);
            } else if !is_last {
                open.push((o, n, true));
            }
            return;
        }
        let (mut a, mut b) = (o.start, n.start);
        for (one, other) in kept {
            self.places[one] = Some(other);
            open.push((a..one, b..other, is_last));
            (a, b) = (one + 1, other + 1);
        }
        open.push((a..o.end, b..n.end, is_last));
    }

    fn words_of(&mut self, piece: &Piece) -> HashSet<usize> {
        let said = piece.key.to_lowercase();
        let words = said.split(|c: char| !c.is_alphabetic() && !c.is_numeric());
        let words = words.filter(|word| !word.is_empty());
        words
            .map(|word| {
                let next = self.words.len();
                *self.words.entry(word.to_owned()).or_insert(next)
            })
            .collect()
    }

    /// Then, in between, what is most alike.
    fn reworded(&mut self, o: Range<usize>, n: Range<usize>) {
        let (old, new) = (self.old, self.new);
        let one: Vec<_> = (old.pieces[o.clone()].iter())
            .map(|piece| self.words_of(piece))
            .collect();
        let other: Vec<_> = (new.pieces[n.clone()].iter())
            .map(|piece| self.words_of(piece))
            .collect();
        let most_words = one.iter().map(HashSet::len).sum::<usize>().max(one.len());
        if !self.spends(most_words.saturating_mul(other.len())) {
            return;
        }
        let alike = |a: usize, b: usize| {
            let (from, to) = (o.start + a, n.start + b);
            if self.from[from] == self.to[to] {
                return 3.;
            }
            let (most, least) = (
                one[a].len().max(other[b].len()),
                one[a].len().min(other[b].len()),
            );
            if most <= 1 || least * 2 < most || old.pieces[from].is_exact != new.pieces[to].is_exact
            {
                return 0.;
            }
            let shared = one[a].intersection(&other[b]).count();
            if shared * 2 >= most {
                shared as f64 / most as f64
            } else {
                0.
            }
        };
        let wide = other.len() + 1;
        let mut best = vec![0_f64; (one.len() + 1) * wide];
        let mut same = best.clone();
        for a in (0..one.len()).rev() {
            for b in (0..other.len()).rev() {
                let here = a * wide + b;
                same[here] = alike(a, b);
                let both = if same[here] > 0. {
                    same[here] + best[here + wide + 1]
                } else {
                    0.
                };
                best[here] = best[here + wide].max(best[here + 1]).max(both);
            }
        }
        let (mut a, mut b) = (0, 0);
        while a < one.len() && b < other.len() {
            let here = a * wide + b;
            if same[here] > 0. && best[here] <= same[here] + best[here + wide + 1] {
                self.places[o.start + a] = Some(n.start + b);
                (a, b) = (a + 1, b + 1);
            } else if best[here] <= best[here + wide] {
                a += 1;
            } else {
                b += 1;
            }
        }
    }
}

/// Of pairs in the first one's order, the most whose second ones are in order too.
fn longest_order(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; pairs.len()];
    for (index, pair) in pairs.iter().enumerate() {
        let low = ends.partition_point(|end| pairs[*end].1 < pair.1);
        before[index] = low.checked_sub(1).map(|low| ends[low]);
        if low == ends.len() {
            ends.push(index);
        } else {
            ends[low] = index;
        }
    }
    let mut out = Vec::new();
    let mut at = ends.last().copied();
    while let Some(index) = at {
        out.push(pairs[index]);
        at = before[index];
    }
    out.reverse();
    out
}

#[cfg(test)]
mod tests {
    use super::merged;

    const BASE: &str = "# Plan\n\nThe sale runs in January.\n\n- cups\n- kettles\n\nEnd.";

    fn both(mine: (&str, &str), theirs: (&str, &str)) -> String {
        let new = |(one, other): (&str, &str)| BASE.replace(one, other);
        merged(BASE, &new(mine), &new(theirs))
    }

    #[test]
    fn changes_in_two_places_both_stand() {
        assert_eq!(
            both(("# Plan", "# My plan"), ("End.", "The end.\n\nMore.")),
            "# My plan\n\nThe sale runs in January.\n\n- cups\n- kettles\n\nThe end.\n\nMore."
        );
        assert_eq!(
            both(("- cups\n", ""), ("- kettles", "- kettles\n- spoons")),
            "# Plan\n\nThe sale runs in January.\n\n- kettles\n- spoons\n\nEnd."
        );
        assert_eq!(
            both(("x", "x"), ("End.", "Else")),
            BASE.replace("End.", "Else")
        );
        assert_eq!(
            both(("End.", "Else"), ("End.", "Else")),
            BASE.replace("End.", "Else")
        );
    }

    #[test]
    fn on_the_same_line_the_persons_stands() {
        let line = "The sale runs in January.";
        assert_eq!(
            both(
                (line, "The sale runs in May."),
                (line, "The sale runs in June.")
            ),
            BASE.replace(line, "The sale runs in May.")
        );
        // What the agent added beside it stays.
        assert_eq!(
            both(
                (line, "The sale runs in May."),
                (
                    line,
                    "First of all.\n\nThe sale runs in June.\n\nPrices follow."
                )
            ),
            BASE.replace(
                line,
                "First of all.\n\nThe sale runs in May.\n\nPrices follow."
            )
        );
        // Taken out by the person: it stays out.
        let out = both(
            ("The sale runs in January.\n\n", ""),
            (line, "The sale runs in June."),
        );
        assert!(!out.contains("sale"), "{out}");
    }

    #[test]
    fn short_lines_the_same_way() {
        for (mine, theirs, joined) in [
            (
                ("- cups", "- mugs"),
                ("- cups", "- bowls"),
                ("- cups", "- mugs"),
            ),
            (
                ("- cups", "- mugs"),
                ("- cups", "- cups\n- bowls"),
                ("- cups", "- mugs\n- bowls"),
            ),
            (
                ("- cups\n- kettles\n\n", ""),
                ("- cups", "- bowls"),
                ("- cups\n- kettles\n\n", ""),
            ),
            (
                ("- cups", "- cups, large and small"),
                ("- cups\n", ""),
                ("- cups", "- cups, large and small"),
            ),
        ] {
            assert_eq!(both(mine, theirs), BASE.replace(joined.0, joined.1));
        }
    }

    /// Written anew: nothing in them says which one it was, only where they stand. (The same as `testShortNeighboursKeepTheirOrder` there.)
    #[test]
    fn short_neighbours_keep_their_order() {
        let base = "One.\n\nTwo.";
        for (mine, theirs, joined) in [
            ("One.\n\nZwei.", "Eins.\n\nTwo.", "Eins.\n\nZwei."),
            ("Eins.\n\nTwo.", "One.\n\nZwei.", "Eins.\n\nZwei."),
            (
                "One.\n\nZwei.\n\nDrei.",
                "Eins.\n\nTwo.",
                "Eins.\n\nZwei.\n\nDrei.",
            ),
            (
                "One.\n\nZwei.",
                "Eins.\n\nAnders.\n\nTwo.",
                "Eins.\n\nAnders.\n\nZwei.",
            ),
            ("One.\n\nZwei.", "Eins.\n\nDeux.", "Eins.\n\nZwei."),
            ("One.\n\n- Zwei", "Eins.\n\nTwo.", "Eins.\n\n- Zwei"),
            (
                "My own\nof two lines.\n\nTwo.",
                "# Prices\n\nTwo.",
                "My own\nof two lines.\n\nTwo.",
            ),
        ] {
            assert_eq!(merged(base, mine, theirs), joined);
        }
        // Between them they took every line of a piece away: the person's stands.
        let left = merged("Milk\nEggs\nBread\nTea", "Eggs\nBread", "Milk\nTea");
        assert_eq!(left, "Eggs\nBread");
        let plan = "# Plan\n\nOne\n\nTwo\n";
        let (mine, theirs) = (plan.replace("Two", "Two?"), "# Our plan\n\nOne!\n\nTwo\n");
        assert_eq!(merged(plan, &mine, theirs), "# Our plan\n\nOne!\n\nTwo?\n");
        // Another one in its place takes nothing from it: no tick, no sign.
        let task = |first: &str| format!("{first}\n- [ ] Pay rent");
        for (mine, theirs, joined) in [
            ("- [ ] Buy milk", "- [x] Call Ana", "- [ ] Buy milk"),
            ("- [x] Call Ana", "- [ ] Write report", "- [x] Call Ana"),
        ] {
            let out = merged(&task("- [ ] Call Ana"), &task(mine), &task(theirs));
            assert_eq!(out, task(joined));
        }
        let mut seed: u64 = 11;
        let mut next = |most: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % most
        };
        for round in 0..2_000 {
            let rows: Vec<String> = (0..1 + next(7)).map(|at| format!("w{at}")).collect();
            let (mut mine, mut theirs, mut expected) = (rows.clone(), rows.clone(), rows.clone());
            for at in 0..rows.len() {
                let way = next(4);
                if way == 1 || way == 3 {
                    theirs[at] = format!("t{at}");
                    expected[at].clone_from(&theirs[at]);
                }
                if way >= 2 {
                    mine[at] = format!("m{at}");
                    expected[at].clone_from(&mine[at]);
                }
            }
            let text = |rows: &[String]| match round % 2 {
                0 => rows.join("\n\n"),
                _ => format!("- {}", rows.join("\n- ")),
            };
            let out = merged(&text(&rows), &text(&mine), &text(&theirs));
            assert_eq!(out, text(&expected), "{round}");
        }
    }

    /// Whatever two do to it: a line only one of them touched is as they left it, and none stands there twice.
    #[test]
    fn any_two_changes() {
        let mut seed: u64 = 7;
        let mut next = |most: u64| {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % most
        };
        for round in 0..2_000 {
            // (Every other time nearly the same lines.)
            let is_even = round % 2 == 0;
            let count = 1 + next(8);
            let row = |n| {
                Some(if is_even {
                    format!("word{n} line{n} text{n} more{n}")
                } else {
                    format!("- number{n} open from 8 to 5")
                })
            };
            let rows: Vec<Option<String>> = (0..count).map(row).collect();
            let (mut mine, mut theirs, mut expected) = (rows.clone(), rows.clone(), rows.clone());
            for at in 0..rows.len() {
                let by = |who: &str| rows[at].as_ref().map(|row| format!("{row} {who}"));
                match next(6) {
                    0 => (mine[at], expected[at]) = (by("mine"), by("mine")),
                    1 => (theirs[at], expected[at]) = (by("theirs"), by("theirs")),
                    2 => (mine[at], expected[at]) = (None, None),
                    3 => (theirs[at], expected[at]) = (None, None),
                    4 => {
                        (mine[at], theirs[at], expected[at]) =
                            (by("mine"), by("theirs"), by("mine"))
                    }
                    _ => {}
                }
            }
            let text = |rows: &[Option<String>]| {
                let rows: Vec<_> = rows.iter().flatten().map(String::as_str).collect();
                rows.join(if is_even { "\n\n" } else { "\n" })
            };
            let out = merged(&text(&rows), &text(&mine), &text(&theirs));
            assert_eq!(out, text(&expected), "{round}");
        }
    }

    #[test]
    fn both_add_at_the_same_place() {
        assert_eq!(
            both(("End.", "End.\n\nMine."), ("End.", "End.\n\nTheirs.")),
            format!("{BASE}\n\nMine.\n\nTheirs.")
        );
    }

    #[test]
    fn other_line_ends_stay() {
        assert_eq!(
            merged("a\r\nb\r\nc", "A\r\nb\r\nc", "a\r\nb\r\nC"),
            "A\r\nb\r\nC"
        );
        assert_eq!(
            merged("a\r\n\r\nb", "A\r\n\r\nb", "a\r\n\r\nb\r\n\r\nc"),
            "A\r\n\r\nb\r\n\r\nc"
        );
    }

    #[test]
    fn a_long_document_keeps_both() {
        let long: Vec<_> = (0..20_000).map(|n| format!("- line {n}")).collect();
        let long = long.join("\n");
        assert_eq!(
            merged(
                &long,
                &format!("{long}\n- mine"),
                &format!("- theirs\n{long}")
            ),
            format!("- theirs\n{long}\n- mine")
        );
        // Nothing left of it, or much the same everywhere: it still comes to an end, with the person's words.
        let of = |name: &str, most: usize| {
            let lines: Vec<_> = (0..6_000)
                .map(|n| format!("- {name} {}", n % most))
                .collect();
            lines.join("\n")
        };
        let mine = of("mine", 5);
        assert!(merged(&long, &mine, &of("other", 7)).contains(&mine));
    }

    /// Made to be slow: each half has what stands once only inside the next.
    #[test]
    fn no_text_makes_it_slow() {
        let nested = |is_turned: bool| {
            let line = |n: usize| if is_turned { 60_000 - n } else { n };
            let lines: Vec<_> = (0..60_000)
                .map(|n| format!("- {} a b", line(n) % 20_011))
                .collect();
            lines.join("\n")
        };
        let began = std::time::Instant::now();
        let mine = nested(true);
        assert!(
            merged(&nested(false), &mine, &nested(false).replace(" a", " c")).len() >= mine.len()
        );
        assert!(began.elapsed().as_secs() < 20, "{:?}", began.elapsed());
    }

    /// Lines that are nearly the same: each keeps its own change.
    #[test]
    fn lines_that_are_much_alike() {
        let days = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday"];
        let days = days.map(|day| format!("- {day} open 8 to 5"));
        let all = days.join("\n");
        let mine = days[1..].join("\n");
        let theirs = all.replace("Thursday open 8 to 5", "Thursday open 8 to 9");
        assert_eq!(
            merged(&all, &mine, &theirs),
            mine.replace("Thursday open 8 to 5", "Thursday open 8 to 9")
        );
        let mine = all.replace("Tuesday open 8", "Tuesday open 9");
        let theirs = all.replace("- Wednesday open 8 to 5\n", "");
        assert_eq!(
            merged(&all, &mine, &theirs),
            theirs.replace("Tuesday open 8", "Tuesday open 9")
        );
    }

    /// The person's page writes a list anew: other spaces, other numbers. Only what it says counts.
    #[test]
    fn spaces_and_numbers_are_no_change() {
        for (base, mine, theirs, joined) in [
            (
                "1. cups\n2. bowls\n3. spoons",
                "1. new\n2. cups\n3. bowls\n4. spoons",
                "1. cups\n2. blue bowls\n3. spoons",
                "1. new\n2. cups\n3. blue bowls\n4. spoons",
            ),
            (
                "|a|b|\n|-|-|\n|cup|1|\n|pot|2|",
                "| a | b |\n| --- | --- |\n| cup | 5 |\n| pot | 2 |",
                "|a|b|\n|-|-|\n|cup|1|\n|pot|3|\n|jug|4|",
                "| a | b |\n| --- | --- |\n| cup | 5 |\n|pot|3|\n|jug|4|",
            ),
            (
                "- [ ] order bags\n- [ ] print signs",
                "- [x] order bags\n- [ ] print signs",
                "- [ ] order paper bags\n- [ ] print signs",
                "- [x] order paper bags\n- [ ] print signs",
            ),
            (
                "# Plan\n\nOne line\nand another.",
                "## Plan\n\nOne line and another.",
                "# My plan\n\nOne line\nand one more.",
                "## My plan\n\nOne line\nand one more.",
            ),
        ] {
            assert_eq!(merged(base, mine, theirs), joined);
        }
    }

    /// Code and lines that belong together get no empty line in between, and stay in one piece.
    #[test]
    fn code_and_broken_lines_stay_whole() {
        let code = "Before.\n\n```js\nlet a = 1;\n\nlet b = 2;\nsell(a, b);\n```\n\nAfter.";
        let mine = code.replace("a = 1;", "a = 3;");
        let stops = ("sell(a, b);", "sell(a, b);\nstop();");
        assert_eq!(
            merged(code, &mine, &code.replace(stops.0, stops.1)),
            mine.replace(stops.0, stops.1)
        );
        let mine = code.replace("let a = 1;\n\nlet b = 2;\nsell(a, b);", "stop();");
        assert_eq!(
            merged(code, &mine, &code.replace("let b = 2;", "let b = 4;")),
            mine
        );
        let address = "Aere\\\nStreet 1\\\nTown\n\nEnd.";
        assert_eq!(
            merged(
                address,
                &address.replace("Street 1", "Street 2"),
                &address.replace("Town", "City")
            ),
            "Aere\\\nStreet 2\\\nCity\n\nEnd."
        );
        assert_eq!(
            merged(
                "One.\n\nTwo.",
                "One.\n\n| a |\n| --- |\n\nTwo.",
                "One.\n\n```\nx\n```\n\nTwo."
            ),
            "One.\n\n| a |\n| --- |\n\n```\nx\n```\n\nTwo."
        );
    }
}
