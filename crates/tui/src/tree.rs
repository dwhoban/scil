//! Skills nested by group and category, with ticks, folds and a filter. No drawing beyond one line
//! per row, so the checklist and the full-screen app can both use it.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use crossterm::event::KeyCode;
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use ratatui::{
    style::{Color, Stylize},
    text::{Line, Span},
    widgets::ListState,
};
use scil_core::{
    index::{GroupKind, Index, Skill},
    text::clean,
};

/// Position of a skill: its group, then its place in the group.
pub type Id = (usize, usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Row {
    Group(usize),
    /// A category, known by the first skill in it.
    Category(usize, usize),
    Skill(Id),
}

pub struct Tree {
    index: Rc<Index>,
    pub query: String,
    pub ticked: HashSet<Id>,
    folded: HashSet<Row>,
    pub rows: Vec<Row>,
    pub list: ListState,
    /// Shown after a skill's name.
    pub notes: HashMap<Id, Span<'static>>,
    /// Kept because it is large and slow to create.
    matcher: RefCell<Matcher>,
}

impl Tree {
    pub fn new(index: Rc<Index>) -> Self {
        let mut tree = Self {
            index,
            query: String::new(),
            ticked: HashSet::new(),
            folded: HashSet::new(),
            rows: vec![],
            list: ListState::default().with_selected(Some(0)),
            notes: HashMap::new(),
            matcher: RefCell::new(Matcher::new(Config::DEFAULT)),
        };
        tree.rows = tree.visible_rows();
        tree
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    pub fn skill(&self, (group, skill): Id) -> &Skill {
        &self.index.groups[group].skills[skill]
    }

    pub fn ids(&self) -> impl Iterator<Item = Id> {
        self.index.groups.iter().enumerate().flat_map(|(g, group)| (0..group.skills.len()).map(move |s| (g, s)))
    }

    /// Takes over the folds, filter and position of an older version of this tree.
    pub fn resume(&mut self, old: &Self) {
        let group = |name: &str| self.index.groups.iter().position(|group| group.name == name);
        let folded = old.folded.iter().filter_map(|row| match row {
            Row::Group(g) => group(&old.index.groups[*g].name).map(Row::Group),
            _ => None,
        });
        self.folded = folded.collect();
        self.query.clone_from(&old.query);
        self.rows = self.visible_rows();
        self.list = old.list;
        self.move_to(old.list.selected().unwrap_or(0));
    }

    /// The ticked skills, in order.
    pub fn picked(&self) -> Vec<Id> {
        let mut ids: Vec<_> = self.ticked.iter().copied().collect();
        ids.sort_unstable();
        ids
    }

    pub fn toggle_all(&mut self) {
        let all: Vec<_> = self.ids().filter(|id| self.matches(*id)).collect();
        self.toggle(&all);
    }

    /// Handles the keys that move around, fold and tick. Returns whether it used the key.
    pub fn navigate(&mut self, key: KeyCode) -> bool {
        let at = self.list.selected().unwrap_or(0);
        match key {
            KeyCode::Up => self.move_to(if at == 0 { usize::MAX } else { at - 1 }),
            KeyCode::Down => self.move_to(if at + 1 >= self.rows.len() { 0 } else { at + 1 }),
            KeyCode::PageUp => self.move_to(at.saturating_sub(10)),
            KeyCode::PageDown => self.move_to(at + 10),
            KeyCode::Home => self.move_to(0),
            KeyCode::End => self.move_to(usize::MAX),
            KeyCode::Char(' ') => {
                if let Some(row) = self.current() {
                    self.toggle(&self.members(row));
                }
            }
            KeyCode::Left | KeyCode::Right => {
                let open = key == KeyCode::Right;
                match self.current() {
                    Some(row @ (Row::Group(_) | Row::Category(..))) if self.query.is_empty() => {
                        let changed = if open { self.folded.remove(&row) } else { self.folded.insert(row) };
                        self.refresh();
                        if !changed {
                            self.move_to(if open { at + 1 } else { self.heading_above(at) });
                        }
                    }
                    Some(_) if !open => self.move_to(self.heading_above(at)),
                    _ => {}
                }
            }
            _ => return false,
        }
        true
    }

    fn category(&self, group: usize, first: usize) -> Option<&str> {
        self.index.groups[group].skills[first].category.as_deref()
    }

    /// Groups made from a category already show its name.
    fn is_nested(&self, group: usize) -> bool {
        let group = &self.index.groups[group];
        group.kind == GroupKind::Plugin && group.skills.iter().any(|s| s.category.is_some())
    }

    /// Every word must appear in the skill's name, loosely, or in its description, group or category, exactly.
    fn matches(&self, id: Id) -> bool {
        if self.query.is_empty() {
            return true;
        }
        let skill = self.skill(id);
        let mut matcher = self.matcher.borrow_mut();
        self.query.split_whitespace().all(|word| {
            let pattern = Pattern::parse(word, CaseMatching::Ignore, Normalization::Smart);
            let mut buffer = Vec::new();
            let word = word.to_lowercase();
            let contains = |text: Option<&str>| text.is_some_and(|text| text.to_lowercase().contains(&word));
            pattern.score(Utf32Str::new(&skill.name, &mut buffer), &mut matcher).is_some()
                || contains(skill.description.as_deref())
                || contains(skill.category.as_deref())
                || contains(Some(&self.index.groups[id.0].name))
        })
    }

    fn visible_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for (g, group) in self.index.groups.iter().enumerate() {
            let shown: Vec<_> = (0..group.skills.len()).filter(|s| self.matches((g, *s))).collect();
            if shown.is_empty() {
                continue;
            }
            rows.push(Row::Group(g));
            // Folding would hide matches, so a filter overrides it.
            let folded = |row: &Row| self.query.is_empty() && self.folded.contains(row);
            if folded(&Row::Group(g)) {
                continue;
            }
            let nested = self.is_nested(g);
            let mut heading = None;
            for s in shown {
                if nested {
                    let row = Row::Category(
                        g,
                        group.skills.iter().position(|o| o.category == group.skills[s].category).unwrap_or(s),
                    );
                    if heading != Some(row) {
                        heading = Some(row);
                        rows.push(row);
                    }
                    if folded(&row) {
                        continue;
                    }
                }
                rows.push(Row::Skill((g, s)));
            }
        }
        rows
    }

    /// The skills a row stands for, leaving out those the filter hides.
    pub fn members(&self, row: Row) -> Vec<Id> {
        let (group, in_category): (usize, Option<Option<&str>>) = match row {
            Row::Skill(id) => return vec![id],
            Row::Group(group) => (group, None),
            Row::Category(group, first) => (group, Some(self.category(group, first))),
        };
        let skills = self.index.groups[group].skills.iter().enumerate();
        skills
            .filter(|(_, skill)| in_category.is_none_or(|category| skill.category.as_deref() == category))
            .map(|(s, _)| (group, s))
            .filter(|id| self.matches(*id))
            .collect()
    }

    /// Only one skill can be installed under each name, so its copies exclude each other.
    fn other_copy_ticked(&self, id: Id) -> bool {
        let skill = self.skill(id);
        skill.duplicate && self.ticked.iter().any(|other| *other != id && self.skill(*other).name == skill.name)
    }

    pub fn toggle(&mut self, ids: &[Id]) {
        if let [id] = ids {
            if !self.ticked.remove(id) {
                let index = self.index.clone();
                let name = |(g, s): Id| &index.groups[g].skills[s].name;
                self.ticked.retain(|other| name(*other) != name(*id));
                self.ticked.insert(*id);
            }
            return;
        }
        let mut added = false;
        for id in ids {
            // Ticking a whole group should not undo a choice between copies.
            if !self.other_copy_ticked(*id) {
                added |= self.ticked.insert(*id);
            }
        }
        if !added {
            ids.iter().for_each(|id| {
                self.ticked.remove(id);
            });
        }
    }

    pub fn current(&self) -> Option<Row> {
        self.rows.get(self.list.selected()?).copied()
    }

    pub fn move_to(&mut self, row: usize) {
        self.list.select((!self.rows.is_empty()).then(|| row.min(self.rows.len().saturating_sub(1))));
    }

    /// Redraws the tree, staying on the same row if it is still there.
    fn refresh(&mut self) {
        let current = self.current();
        let old = self.list.selected().unwrap_or(0);
        self.rows = self.visible_rows();
        self.move_to(self.rows.iter().position(|row| Some(*row) == current).unwrap_or(old));
    }

    pub fn filter(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.query);
        self.refresh();
        if !self.query.is_empty() {
            self.move_to(self.rows.iter().position(|row| matches!(row, Row::Skill(_))).unwrap_or(0));
        }
    }

    fn heading_above(&self, row: usize) -> usize {
        let is_parent = |candidate: &Row| match self.rows[row] {
            Row::Group(_) => false,
            Row::Category(..) => matches!(candidate, Row::Group(_)),
            Row::Skill(_) => !matches!(candidate, Row::Skill(_)),
        };
        self.rows[..row].iter().rposition(is_parent).unwrap_or(row)
    }

    pub fn line(&self, row: Row) -> Line<'_> {
        let members = self.members(row);
        let ticked = members.iter().filter(|id| self.ticked.contains(id)).count();
        let available = members.iter().filter(|id| self.ticked.contains(id) || !self.other_copy_ticked(**id)).count();
        let tick = match ticked {
            0 => "[ ] ".into(),
            n if n == available => "[x] ".green(),
            _ => "[-] ".green(),
        };
        let heading = |indent: &'static str, name: &str| {
            let fold = if self.query.is_empty() && self.folded.contains(&row) { "▸ " } else { "▾ " };
            let count =
                if ticked > 0 { format!(" ({ticked}/{})", members.len()) } else { format!(" ({})", members.len()) };
            Line::from(vec![indent.into(), fold.dim(), tick.clone(), clean(name).fg(Color::Cyan).bold(), count.dim()])
        };
        match row {
            Row::Group(group) => heading("", &self.index.groups[group].name),
            Row::Category(group, first) => heading("  ", self.category(group, first).unwrap_or("other")),
            Row::Skill(id) => {
                let skill = self.skill(id);
                let indent = if self.is_nested(id.0) { "      " } else { "    " };
                let mut spans: Vec<Span<'_>> = vec![indent.into(), tick, skill.name.as_str().into()];
                if skill.duplicate {
                    let note = if self.other_copy_ticked(id) { "other copy selected, " } else { "" };
                    spans.push(clean(&format!("  ({note}{})", skill.path)).dim());
                }
                if let Some(note) = self.notes.get(&id) {
                    spans.extend(["  ".into(), note.clone()]);
                }
                Line::from(spans)
            }
        }
    }
}
