//! A checklist of skills that filters as you type, for use between ordinary command line output.

use std::{io::stderr, rc::Rc};

use anyhow::{Result, bail};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use ratatui::{
    Frame, Terminal, TerminalOptions, Viewport,
    backend::CrosstermBackend,
    layout::{Constraint, Layout},
    style::{Style, Stylize},
    text::Line,
    widgets::List,
};
use scil_core::{
    index::{Index, Skill},
    text::clean,
};

use crate::tree::{Row, Tree};

const MAX_HEIGHT: u16 = 24;
const HELP: &str = "↑↓ move · space select · ←→ fold · type to filter · ctrl-a all · enter confirm · esc cancel";

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Continue,
    Confirm,
    Cancel,
}

struct Picker {
    question: &'static str,
    tree: Tree,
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
    let mut picker = Picker::new(index, question);
    let (_, screen) = crossterm::terminal::size()?;
    // Room for every row, a question, a description and the help line.
    let height = (picker.tree.rows.len() as u16).saturating_add(3).min(MAX_HEIGHT).min(screen.saturating_sub(1)).max(5);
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
    let picked: Vec<_> = picker.tree.picked().into_iter().map(|(g, s)| &index.groups[g].skills[s]).collect();
    let names: Vec<_> = picked.iter().take(5).map(|skill| skill.name.as_str()).collect();
    let more = if picked.len() > 5 { format!(" and {} more", picked.len() - 5) } else { String::new() };
    eprintln!("> {question} {}{more}", names.join(", "));
    Ok(picked)
}

impl Picker {
    fn new(index: &Index, question: &'static str) -> Self {
        Self { question, tree: Tree::new(Rc::new(index.clone())), hint: None }
    }

    fn press(&mut self, key: KeyEvent) -> Step {
        self.hint = None;
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if control => return Step::Cancel,
            KeyCode::Char('a') if control => self.tree.toggle_all(),
            KeyCode::Char('u') if control => self.tree.filter(String::clear),
            KeyCode::Esc if self.tree.query.is_empty() => return Step::Cancel,
            KeyCode::Esc => self.tree.filter(String::clear),
            KeyCode::Enter if self.tree.ticked.is_empty() => {
                self.hint = Some("Nothing is selected. Press space to select.");
            }
            KeyCode::Enter => return Step::Confirm,
            code if self.tree.navigate(code) => {}
            KeyCode::Backspace => self.tree.filter(|query| {
                query.pop();
            }),
            KeyCode::Char(c) if !control && !key.modifiers.contains(KeyModifiers::ALT) => {
                self.tree.filter(|query| query.push(c));
            }
            _ => {}
        }
        Step::Continue
    }

    fn draw(&mut self, frame: &mut Frame<'_>) {
        let rows = [Constraint::Length(1), Constraint::Min(1), Constraint::Length(1), Constraint::Length(1)];
        let [question, list, about, help] = Layout::vertical(rows).areas(frame.area());

        let count = match self.tree.ticked.len() {
            0 => String::new(),
            count => format!("  {count} selected"),
        };
        let prompt = format!("? {} ", self.question);
        frame.render_widget(
            Line::from(vec![prompt.as_str().bold(), self.tree.query.as_str().into(), count.green()]),
            question,
        );
        let column = Line::from(prompt.as_str()).width() + Line::from(self.tree.query.as_str()).width();
        frame.set_cursor_position((question.x + (column as u16).min(question.width - 1), question.y));

        let lines: Vec<_> = self.tree.rows.iter().map(|row| self.tree.line(*row)).collect();
        if lines.is_empty() {
            frame.render_widget("  No skill matches. Press esc to clear the filter.".dim(), list);
        } else {
            let mut state = self.tree.list;
            let widget = List::new(lines).highlight_symbol("> ").highlight_style(Style::new().bold());
            frame.render_stateful_widget(widget, list, &mut state);
            self.tree.list = state;
        }

        let description = match self.tree.current() {
            Some(Row::Skill(id)) => self.tree.skill(id).description.as_deref(),
            Some(Row::Group(group)) => self.tree.index().groups[group].description.as_deref(),
            _ => None,
        };
        frame.render_widget(clean(description.unwrap_or("")).dim(), about);
        let help_text = self.hint.map_or(HELP.dim(), |hint| hint.yellow());
        frame.render_widget(help_text, help);
    }
}

#[cfg(test)]
mod tests {
    use ratatui::backend::TestBackend;
    use scil_core::index::{Group, GroupKind};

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

    fn press(picker: &mut Picker, keys: &str) -> Step {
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

    fn screen(picker: &mut Picker) -> String {
        let mut terminal = Terminal::new(TestBackend::new(60, 14)).unwrap();
        terminal.draw(|frame| picker.draw(frame)).unwrap();
        let buffer = terminal.backend().buffer();
        let row = |y| (0..60).map(|x| buffer[(x, y)].symbol()).collect::<String>().trim_end().to_owned();
        (0..12).map(row).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n")
    }

    fn names(picker: &Picker) -> Vec<String> {
        picker.tree.picked().into_iter().map(|id| picker.tree.skill(id).name.clone()).collect()
    }

    #[test]
    fn nests_groups_and_ticks_them_whole() {
        let index = index();
        let mut picker = Picker::new(&index, "Which skills?");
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
        let mut picker = Picker::new(&index, "Which skills?");
        press(&mut picker, "td");
        assert_eq!(picker.tree.rows, [Row::Group(0), Row::Category(0, 1), Row::Skill((0, 1))]);
        press(&mut picker, "↑↑ ⎋");
        assert_eq!(names(&picker), ["tdd"]);
        assert_eq!(picker.tree.rows.len(), 9, "clearing the filter brings everything back");
    }

    #[test]
    fn copies_exclude_each_other() {
        let index = index();
        let mut picker = Picker::new(&index, "Which skills?");
        press(&mut picker, " "); // the whole plugin, with its copy of twin
        press(&mut picker, "↑ "); // the other copy, chosen by itself, replaces it
        assert_eq!(names(&picker).iter().filter(|name| *name == "twin").count(), 1);
        assert!(picker.tree.ticked.contains(&(1, 1)));
        picker.press(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(
            picker.tree.ticked.contains(&(1, 1)) && !picker.tree.ticked.contains(&(0, 2)),
            "selecting all keeps that choice"
        );
        assert_eq!(names(&picker), ["plan", "tdd", "lint", "twin"]);
    }

    #[test]
    fn folds_and_unfolds() {
        let index = index();
        let mut picker = Picker::new(&index, "Which skills?");
        press(&mut picker, "←");
        assert_eq!(picker.tree.rows.len(), 4);
        press(&mut picker, "→→→");
        assert_eq!(picker.tree.current(), Some(Row::Skill((0, 0))));
        press(&mut picker, "←");
        assert_eq!(picker.tree.current(), Some(Row::Category(0, 0)));
    }

    #[test]
    fn enter_needs_a_choice_and_escape_clears_before_cancelling() {
        let index = index();
        let mut picker = Picker::new(&index, "Which skills?");
        assert_eq!(press(&mut picker, "⏎"), Step::Continue);
        assert!(picker.hint.is_some());
        assert_eq!(press(&mut picker, "zzz⏎"), Step::Continue);
        assert!(screen(&mut picker).contains("No skill matches"));
        assert_eq!(press(&mut picker, " ⎋"), Step::Continue);
        assert_eq!(press(&mut picker, "⎋"), Step::Cancel);
    }
}
