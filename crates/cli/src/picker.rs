//! A checklist of skills, nested by plugin and category, that filters as you type.

use std::{collections::HashSet, io::stderr};

use anyhow::{Result, bail};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use nucleo_matcher::{
    Config, Matcher, Utf32Str,
    pattern::{CaseMatching, Normalization, Pattern},
};
use ratatui::{
    Frame, Terminal, TerminalOptions, Viewport,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Color, Style, Stylize},
    text::{Line, Span},
    widgets::{List, ListState},
};
use scil_core::index::{GroupKind, Index, Skill};

use crate::output::clean;

const MAX_HEIGHT: u16 = 24;
const HELP: &str = "↑↓ move · space select · ←→ fold · type to filter · ctrl-a all · enter confirm · esc cancel";

/// Position of a skill: its group, then its place in the group.
type Id = (usize, usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Row<'a> {
    Group(usize),
    Category(usize, Option<&'a str>),
    Skill(Id),
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Continue,
    Confirm,
    Cancel,
}

struct Picker<'a> {
    question: &'static str,
    index: &'a Index,
    query: String,
    ticked: HashSet<Id>,
    folded: HashSet<Row<'a>>,
    rows: Vec<Row<'a>>,
    list: ListState,
    hint: Option<&'static str>,
}

/// Restores the terminal however the picker ends, including by a panic.
struct RawMode;

impl RawMode {
    fn enable() -> Result<Self> {
        enable_raw_mode()?;
        Ok(Self)
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        let _ = disable_raw_mode();
        let _ = crossterm::execute!(stderr(), crossterm::cursor::Show);
    }
}

pub fn pick<'a>(index: &'a Index, question: &'static str, unchanged: &str) -> Result<Vec<&'a Skill>> {
    let mut picker = Picker { question, ..Picker::new(index) };
    let (_, screen) = crossterm::terminal::size()?;
    // Room for every row, a question, a description and the help line.
    let height = (picker.rows.len() as u16).saturating_add(3).min(MAX_HEIGHT).min(screen.saturating_sub(1)).max(5);
    let step = {
        let _raw = RawMode::enable()?;
        let options = TerminalOptions { viewport: Viewport::Inline(height) };
        let mut terminal = Terminal::with_options(CrosstermBackend::new(stderr()), options)?;
        let step = loop {
            terminal.draw(|frame| picker.draw(frame))?;
            if let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
            {
                match picker.press(key) {
                    Step::Continue => {}
                    step => break step,
                }
            }
        };
        terminal.clear()?;
        step
    };
    if step == Step::Cancel {
        bail!("cancelled; {unchanged}");
    }
    let picked = picker.picked();
    let names: Vec<_> = picked.iter().take(5).map(|skill| skill.name.as_str()).collect();
    let more = if picked.len() > 5 { format!(" and {} more", picked.len() - 5) } else { String::new() };
    eprintln!("> {question} {}{more}", names.join(", "));
    Ok(picked)
}

impl<'a> Picker<'a> {
    fn new(index: &'a Index) -> Self {
        let mut picker = Self {
            question: "Which skills?",
            index,
            query: String::new(),
            ticked: HashSet::new(),
            folded: HashSet::new(),
            rows: vec![],
            list: ListState::default().with_selected(Some(0)),
            hint: None,
        };
        picker.rows = picker.visible_rows();
        picker
    }

    fn skill(&self, (group, skill): Id) -> &'a Skill {
        &self.index.groups[group].skills[skill]
    }

    fn picked(&self) -> Vec<&'a Skill> {
        let mut ids: Vec<_> = self.ticked.iter().copied().collect();
        ids.sort_unstable();
        ids.into_iter().map(|id| self.skill(id)).collect()
    }

    /// Every word must appear in the skill's name, loosely, or in its description, group or category, exactly.
    fn matches(&self, id: Id) -> bool {
        let skill = self.skill(id);
        let mut matcher = Matcher::new(Config::DEFAULT);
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

    fn visible_rows(&self) -> Vec<Row<'a>> {
        let mut rows = Vec::new();
        for (g, group) in self.index.groups.iter().enumerate() {
            let shown: Vec<_> = (0..group.skills.len()).filter(|s| self.matches((g, *s))).collect();
            if shown.is_empty() {
                continue;
            }
            rows.push(Row::Group(g));
            // Folding would hide matches, so a filter overrides it.
            let folded = |row: &Row<'a>| self.query.is_empty() && self.folded.contains(row);
            if folded(&Row::Group(g)) {
                continue;
            }
            // Groups made from a category already show its name.
            let nested = group.kind == GroupKind::Plugin && group.skills.iter().any(|s| s.category.is_some());
            let mut heading = None;
            for s in shown {
                if nested {
                    let row = Row::Category(g, group.skills[s].category.as_deref());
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
    fn members(&self, row: Row<'a>) -> Vec<Id> {
        let (group, in_category): (usize, Option<Option<&str>>) = match row {
            Row::Skill(id) => return vec![id],
            Row::Group(group) => (group, None),
            Row::Category(group, category) => (group, Some(category)),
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

    fn toggle(&mut self, ids: &[Id]) {
        if let [id] = ids {
            if !self.ticked.remove(id) {
                let name = &self.skill(*id).name;
                let index = self.index;
                self.ticked.retain(|(g, s)| index.groups[*g].skills[*s].name != *name);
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

    fn current(&self) -> Option<Row<'a>> {
        self.rows.get(self.list.selected()?).copied()
    }

    fn move_to(&mut self, row: usize) {
        self.list.select((!self.rows.is_empty()).then(|| row.min(self.rows.len().saturating_sub(1))));
    }

    /// Redraws the tree, staying on the same row if it is still there.
    fn refresh(&mut self) {
        let current = self.current();
        let old = self.list.selected().unwrap_or(0);
        self.rows = self.visible_rows();
        self.move_to(self.rows.iter().position(|row| Some(*row) == current).unwrap_or(old));
    }

    fn filter(&mut self, change: impl FnOnce(&mut String)) {
        change(&mut self.query);
        self.refresh();
        if !self.query.is_empty() {
            self.move_to(self.rows.iter().position(|row| matches!(row, Row::Skill(_))).unwrap_or(0));
        }
    }

    fn heading_above(&self, row: usize) -> usize {
        let is_parent = |candidate: &Row<'a>| match self.rows[row] {
            Row::Group(_) => false,
            Row::Category(..) => matches!(candidate, Row::Group(_)),
            Row::Skill(_) => !matches!(candidate, Row::Skill(_)),
        };
        self.rows[..row].iter().rposition(is_parent).unwrap_or(row)
    }

    fn press(&mut self, key: KeyEvent) -> Step {
        self.hint = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        let at = self.list.selected().unwrap_or(0);
        match key.code {
            KeyCode::Char('c') if control => return Step::Cancel,
            KeyCode::Char('a') if control => {
                let all: Vec<_> = (0..self.index.groups.len()).flat_map(|g| self.members(Row::Group(g))).collect();
                self.toggle(&all);
            }
            KeyCode::Char('u') if control => self.filter(String::clear),
            KeyCode::Esc if self.query.is_empty() => return Step::Cancel,
            KeyCode::Esc => self.filter(String::clear),
            KeyCode::Enter if self.ticked.is_empty() => self.hint = Some("Nothing is selected. Press space to select."),
            KeyCode::Enter => return Step::Confirm,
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
                let open = key.code == KeyCode::Right;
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
            KeyCode::Backspace => self.filter(|query| {
                query.pop();
            }),
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.filter(|query| query.push(c));
            }
            _ => {}
        }
        Step::Continue
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let rows = [Constraint::Length(1), Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)];
        let [question, list, about, help] = Layout::vertical(rows).areas(frame.area());

        let count = match self.ticked.len() {
            0 => String::new(),
            count => format!("  {count} selected"),
        };
        let prompt = format!("? {} ", self.question);
        frame.render_widget(
            Line::from(vec![prompt.as_str().bold(), self.query.as_str().into(), count.green()]),
            question,
        );
        let column = Line::from(prompt.as_str()).width() + Line::from(self.query.as_str()).width();
        frame.set_cursor_position((question.x + (column as u16).min(question.width - 1), question.y));

        let lines: Vec<_> = self.rows.iter().map(|row| self.line(*row)).collect();
        if lines.is_empty() {
            frame.render_widget("  No skill matches. Press esc to clear the filter.".dim(), list);
        } else {
            let widget = List::new(lines).highlight_symbol("> ").highlight_style(Style::new().bold());
            frame.render_stateful_widget(widget, list, &mut self.list);
        }

        let description = match self.current() {
            Some(Row::Skill(id)) => self.skill(id).description.as_deref(),
            Some(Row::Group(group)) => self.index.groups[group].description.as_deref(),
            _ => None,
        };
        frame.render_widget(clean(description.unwrap_or("")).dim(), about);
        let help_text = self.hint.map_or(HELP.dim(), |hint| hint.yellow());
        frame.render_widget(help_text, help);
    }

    fn line(&self, row: Row<'a>) -> Line<'a> {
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
            Row::Category(_, category) => heading("  ", category.unwrap_or("other")),
            Row::Skill(id) => {
                let skill = self.skill(id);
                let nested = self.index.groups[id.0].kind == GroupKind::Plugin
                    && self.index.groups[id.0].skills.iter().any(|s| s.category.is_some());
                let indent = if nested { "      " } else { "    " };
                let mut spans: Vec<Span<'_>> = vec![indent.into(), tick, skill.name.as_str().into()];
                if skill.duplicate {
                    let note = if self.other_copy_ticked(id) { "other copy selected, " } else { "" };
                    spans.push(clean(&format!("  ({note}{})", skill.path)).dim());
                }
                Line::from(spans)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use scil_core::index::Group;

    use super::*;

    fn skill(name: &str, category: Option<&str>, duplicate: bool) -> Skill {
        Skill {
            name: name.into(),
            description: Some(format!("About {name}")),
            path: format!("p/{name}"),
            category: category.map(str::to_owned),
            duplicate,
            preferred: false,
        }
    }

    fn index() -> Index {
        let group =
            |name: &str, kind, skills| Group { name: name.into(), kind, path: name.into(), description: None, skills };
        let plugin = vec![
            skill("plan", Some("daily"), false),
            skill("tdd", Some("eng"), false),
            skill("twin", Some("eng"), true),
        ];
        let other = vec![skill("lint", None, false), skill("twin", None, true)];
        Index {
            groups: vec![group("pack", GroupKind::Plugin, plugin), group("extra", GroupKind::Directory, other)],
            ..Index::default()
        }
    }

    fn press(picker: &mut Picker<'_>, keys: &str) -> Step {
        let mut step = Step::Continue;
        for key in keys.chars() {
            let code = match key {
                '↓' => KeyCode::Down,
                '↑' => KeyCode::Up,
                '←' => KeyCode::Left,
                '→' => KeyCode::Right,
                '⏎' => KeyCode::Enter,
                '⎋' => KeyCode::Esc,
                c => KeyCode::Char(c),
            };
            step = picker.press(code.into());
        }
        step
    }

    fn screen(picker: &mut Picker<'_>) -> String {
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        terminal.draw(|frame| picker.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_owned();
        (0..12).map(row).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
    }

    fn names(picker: &Picker<'_>) -> Vec<String> {
        picker.picked().iter().map(|s| s.name.clone()).collect()
    }

    #[test]
    fn nests_groups_and_ticks_them_whole() {
        let index = index();
        let mut picker = Picker::new(&index);
        press(&mut picker, "↓↓↓ ");
        assert_eq!(
            screen(&mut picker),
            "? Which skills?   2 selected\n\
             \x20 ▾ [-] pack (2/3)\n\
             \x20   ▾ [ ] daily (1)\n\
             \x20       [ ] plan\n\
             >   ▾ [x] eng (2/2)\n\
             \x20       [x] tdd\n\
             \x20       [x] twin  (p/twin)\n\
             \x20 ▾ [ ] extra (2)\n\
             \x20     [ ] lint\n\
             \x20     [ ] twin  (other copy selected, p/twin)"
        );
        press(&mut picker, " ");
        assert!(names(&picker).is_empty(), "a second press clears the group");
    }

    #[test]
    fn a_group_only_ticks_what_the_filter_shows() {
        let index = index();
        let mut picker = Picker::new(&index);
        press(&mut picker, "td");
        assert_eq!(picker.rows, [Row::Group(0), Row::Category(0, Some("eng")), Row::Skill((0, 1))]);
        press(&mut picker, "↑↑ ⎋");
        assert_eq!(names(&picker), ["tdd"]);
        assert_eq!(picker.rows.len(), 9, "clearing the filter brings everything back");
    }

    #[test]
    fn copies_exclude_each_other() {
        let index = index();
        let mut picker = Picker::new(&index);
        press(&mut picker, " "); // the whole plugin, with its copy of twin
        press(&mut picker, "↑ "); // the other copy, chosen by itself, replaces it
        assert_eq!(picker.picked().iter().filter(|s| s.name == "twin").count(), 1);
        assert!(picker.ticked.contains(&(1, 1)));
        picker.press(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(picker.ticked.contains(&(1, 1)) && !picker.ticked.contains(&(0, 2)), "selecting all keeps that choice");
        assert_eq!(names(&picker), ["plan", "tdd", "lint", "twin"]);
    }

    #[test]
    fn folds_and_unfolds() {
        let index = index();
        let mut picker = Picker::new(&index);
        press(&mut picker, "←");
        assert_eq!(picker.rows.len(), 4);
        press(&mut picker, "→→→");
        assert_eq!(picker.current(), Some(Row::Skill((0, 0))));
        press(&mut picker, "←");
        assert_eq!(picker.current(), Some(Row::Category(0, Some("daily"))));
    }

    #[test]
    fn enter_needs_a_choice_and_escape_clears_before_cancelling() {
        let index = index();
        let mut picker = Picker::new(&index);
        assert_eq!(press(&mut picker, "⏎"), Step::Continue);
        assert!(picker.hint.is_some());
        assert_eq!(press(&mut picker, "zzz⏎"), Step::Continue);
        assert!(screen(&mut picker).contains("No skill matches"));
        assert_eq!(press(&mut picker, " ⎋"), Step::Continue);
        assert_eq!(press(&mut picker, "⎋"), Step::Cancel);
    }
}
