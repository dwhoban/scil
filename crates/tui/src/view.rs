//! Draws the full-screen app.

use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style, Stylize},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Clear, List, Paragraph, Wrap},
};
use scil_core::text::{clean, version};

use crate::app::{App, Popup, Status, Tab, scope_name};

const ACCENT: Color = Color::Cyan;
const SPINNER: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];
const HELP: &[(&str, &str)] = &[
    ("↑ ↓  j k", "move"),
    ("← →  h l", "fold and unfold"),
    ("space", "select a skill or a whole group"),
    ("a", "select everything shown"),
    ("/", "filter; enter keeps it, esc clears it"),
    ("tab  1 2 3", "switch between project, global and repository"),
    ("shift ↑ ↓  J K", "scroll the preview (ctrl-d and ctrl-u for more)"),
    ("s", "search for skills by name or topic"),
    ("o", "open a repository or folder"),
    ("i", "install the selected skills"),
    ("u", "check for updates, for the selected skills or all"),
    ("d", "show what an update would change in one skill"),
    ("b", "go back to the version before the last update"),
    ("p", "pin the selected skills to their version, or unpin them"),
    ("x", "remove the selected skills"),
    ("q", "quit"),
];

pub fn draw(app: &mut App, frame: &mut Frame<'_>, tick: usize) {
    let rows = [Constraint::Length(1), Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)];
    let [tabs, body, status, keys] = Layout::vertical(rows).areas(frame.area());
    draw_tabs(app, frame, tabs);
    // Side by side needs room for both; otherwise the preview goes below, or not at all.
    let (list, preview) = if body.width >= 90 {
        let [list, preview] = Layout::horizontal([Constraint::Percentage(42), Constraint::Fill(1)]).areas(body);
        (list, Some(preview))
    } else if body.height >= 20 {
        let [list, preview] = Layout::vertical([Constraint::Percentage(55), Constraint::Fill(1)]).areas(body);
        (list, Some(preview))
    } else {
        (body, None)
    };
    draw_tree(app, frame, list);
    if let Some(preview) = preview {
        draw_preview(app, frame, preview);
    }
    draw_status(app, frame, status, tick);
    draw_keys(app, frame, keys);
    if let Some(popup) = &app.popup {
        draw_popup(app, popup, frame);
    }
}

fn panel() -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded).border_style(Style::new().dim())
}

fn draw_tabs(app: &App, frame: &mut Frame<'_>, area: Rect) {
    let mut spans = vec![" scil ".bold().fg(ACCENT)];
    for (n, tab) in app.tabs().into_iter().enumerate() {
        let title = match (tab, &app.repository) {
            (Tab::Place(place), _) => {
                let place = &app.places[place];
                let name = if scope_name(&place.location) == "project" { "Project" } else { "Global" };
                format!(" {} {name} ({}) ", n + 1, place.tree.ids().count())
            }
            (Tab::Repository, Some(open)) => {
                let version = version(&open.snapshot.reference, &open.snapshot.tree.commit);
                format!(" {} {} {version} ({}) ", n + 1, open.snapshot.repo, open.tree.ids().count())
            }
            (Tab::Repository, None) => continue,
        };
        let title = Span::from(clean(&title));
        spans.extend([" ".into(), if tab == app.tab { title.reversed().bold() } else { title.dim() }]);
    }
    frame.render_widget(Line::from(spans), area);
}

fn draw_tree(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    let filtering = app.filtering;
    let empty = match app.tab {
        Tab::Place(_) => "No skills are installed here. Press s to search, or o to open a repository.",
        Tab::Repository => "This repository has no skills.",
    };
    let Some(tree) = app.tree_mut() else { return };
    let mut block = panel();
    if filtering || !tree.query.is_empty() {
        block = block.title(Line::from(vec![" / ".bold().fg(ACCENT), clean(&tree.query).into(), " ".into()]));
    }
    if !tree.ticked.is_empty() {
        block = block.title(Line::from(format!(" {} selected ", tree.ticked.len()).green()).right_aligned());
    }
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if filtering {
        let column = 4 + Line::from(tree.query.as_str()).width() as u16;
        frame.set_cursor_position((area.x + column.min(area.width.saturating_sub(2)), area.y));
    }
    if tree.rows.is_empty() {
        let text = if tree.query.is_empty() { empty } else { "No skill matches. Press esc to clear the filter." };
        frame.render_widget(Paragraph::new(text.dim()).wrap(Wrap { trim: true }), inner);
        return;
    }
    // Only build the lines that can be seen.
    let mut state = tree.list;
    let selected = state.selected().unwrap_or(0);
    let height = usize::from(inner.height).max(1);
    let start = state.offset().min(selected).max((selected + 1).saturating_sub(height));
    let start = start.min(tree.rows.len().saturating_sub(height));
    let lines: Vec<_> = tree.rows.iter().skip(start).take(height).map(|row| tree.line(*row)).collect();
    *state.offset_mut() = start;
    let list = List::new(lines).highlight_symbol("› ").highlight_style(Style::new().bold().bg(Color::Indexed(236)));
    let mut window = ratatui::widgets::ListState::default().with_selected(Some(selected - start));
    frame.render_stateful_widget(list, inner, &mut window);
    tree.list = state;
}

fn draw_preview(app: &mut App, frame: &mut Frame<'_>, area: Rect) {
    let block = panel().padding(ratatui::widgets::Padding::horizontal(1));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let lines = app.preview.text.lines.iter().filter_map(|line| fit_table(line, inner.width));
    let text = Paragraph::new(lines.collect::<Vec<_>>()).wrap(Wrap { trim: false });
    // Stop while some of the text is still in sight.
    let last = text.line_count(inner.width).saturating_sub(usize::from(inner.height) / 2);
    app.preview.scroll = app.preview.scroll.min(u16::try_from(last).unwrap_or(u16::MAX));
    frame.render_widget(text.scroll((app.preview.scroll, 0)), inner);
}

/// Tables are drawn as boxes, which fall apart when they wrap. Rows that are too wide lose their
/// padding instead, and lines that are only border are left out.
fn fit_table<'a>(line: &'a Line<'_>, width: u16) -> Option<Line<'a>> {
    let start = line.spans.iter().find_map(|span| span.content.chars().next());
    if line.width() <= usize::from(width) || !matches!(start, Some('┌' | '├' | '└' | '│')) {
        return Some(Line::from(line.spans.iter().map(borrow).collect::<Vec<_>>()).style(line.style));
    }
    if start != Some('│') {
        return None;
    }
    let mut after_space = false;
    let spans = line.spans.iter().map(|span| {
        let squeeze = |c: &char| {
            let keep = *c != ' ' || !after_space;
            after_space = *c == ' ';
            keep
        };
        Span::styled(span.content.chars().filter(squeeze).collect::<String>(), span.style)
    });
    Some(Line::from(spans.collect::<Vec<_>>()).style(line.style))
}

fn borrow<'a>(span: &'a Span<'_>) -> Span<'a> {
    Span::styled(span.content.as_ref(), span.style)
}

fn draw_status(app: &App, frame: &mut Frame<'_>, area: Rect, tick: usize) {
    let mut spans = vec![" ".into()];
    match &app.status {
        Status::Good(text) => spans.push(clean(text).green()),
        Status::Hint(text) => spans.push(clean(text).yellow()),
        Status::Bad(text) => spans.push(clean(text).red()),
        Status::Quiet => {
            if let Some(busy) = &app.busy {
                spans.extend([SPINNER[tick % SPINNER.len()].fg(ACCENT), format!(" {} ", clean(&busy.label)).into()]);
                if let Some(total) = busy.total.filter(|total| *total > 0) {
                    let filled = (busy.done * 20 / total).min(20);
                    spans.extend(["━".repeat(filled).fg(ACCENT), "━".repeat(20 - filled).dim()]);
                    spans.push(format!(" {}/{total}", busy.done).dim());
                }
            }
        }
    }
    frame.render_widget(Line::from(spans), area);
}

fn draw_keys(app: &App, frame: &mut Frame<'_>, area: Rect) {
    let keys: &[_] = match (app.filtering, app.tab) {
        (true, _) => &[("type", "filter"), ("↑↓", "move"), ("space", "select"), ("enter", "done"), ("esc", "clear")],
        (_, Tab::Place(_)) => &[
            ("space", "select"),
            ("/", "filter"),
            ("u", "update"),
            ("x", "remove"),
            ("s", "search"),
            ("o", "open"),
            ("?", "keys"),
            ("q", "quit"),
        ],
        (_, Tab::Repository) => &[
            ("space", "select"),
            ("/", "filter"),
            ("i", "install"),
            ("o", "open"),
            ("tab", "installed"),
            ("?", "keys"),
            ("q", "quit"),
        ],
    };
    frame.render_widget(key_line(keys), area);
}

fn key_line(keys: &[(&'static str, &'static str)]) -> Line<'static> {
    let pairs =
        keys.iter().flat_map(|(key, action)| [format!(" {key}").bold().fg(ACCENT), format!(" {action} ").dim()]);
    Line::from(pairs.collect::<Vec<_>>())
}

fn draw_popup(app: &App, popup: &Popup, frame: &mut Frame<'_>) {
    let mut text = Text::default();
    let mut keys: &[_];
    let option = |at: bool, mark: &str, label: &str| {
        let line = Line::from(format!("{} {mark} {}", if at { "›" } else { " " }, clean(label)));
        if at { line.bold() } else { line }
    };
    let title = match popup {
        Popup::Help => {
            keys = &[("esc", "close")];
            for (key, action) in HELP {
                text.push_line(Line::from(vec![format!("{key:<16}").fg(ACCENT), (*action).into()]));
            }
            "Keys".to_owned()
        }
        Popup::Message { title, lines } => {
            keys = &[("esc", "close")];
            text.extend(lines.iter().map(|line| Line::from(clean(line))));
            title.clone()
        }
        Popup::Open { input, known, at } => {
            keys = &[("enter", "open"), ("↑↓", "choose"), ("esc", "cancel")];
            text.push_line(Line::from(vec![
                "owner/repo, URL or ./folder: ".into(),
                clean(input).bold(),
                "▏".fg(ACCENT),
            ]));
            if !known.is_empty() {
                text.extend(["".into(), Line::from("Installed from:".dim())]);
                text.extend(known.iter().enumerate().map(|(n, name)| option(*at == Some(n), "", name)));
            }
            if let Status::Bad(error) = &app.status {
                text.extend(["".into(), Line::from(clean(error).red())]);
            }
            "Open a repository".to_owned()
        }
        Popup::Search { input, found, at } => {
            keys = &[("enter", "open"), ("↑↓", "choose"), ("esc", "cancel")];
            text.push_line(Line::from(vec!["Search: ".into(), clean(input).bold(), "▏".fg(ACCENT)]));
            text.push_line("");
            for (n, listing) in found.iter().map(|n| &app.catalogue[*n]).enumerate() {
                let label = format!("{}  {}", listing.name, listing.source);
                text.push_line(option(n == *at, "", &label.chars().take(80).collect::<String>()));
            }
            match found.get(*at).map(|n| &app.catalogue[*n]) {
                Some(listing) => {
                    let words = clean(&listing.description).split_whitespace().collect::<Vec<_>>().join(" ");
                    text.extend(["".into(), Line::from(words.chars().take(240).collect::<String>()).dim()]);
                }
                None => text.push_line("No skill matches.".dim()),
            }
            if let Status::Bad(error) = &app.status {
                text.extend(["".into(), Line::from(clean(error).red())]);
            }
            "Search. Nobody has checked these skills for you".to_owned()
        }
        Popup::Install { skills, place, agents, at } => {
            keys = &[("enter", "install"), ("space", "choose"), ("esc", "cancel")];
            text.push_line(names(skills.iter().map(|skill| skill.name.as_str())));
            text.extend(["".into(), Line::from("Where".dim())]);
            for (n, option_place) in app.places.iter().enumerate() {
                let mark = if n == *place { "(•)" } else { "( )" };
                let dir = option_place.location.skills_dir();
                let label = format!("{:<8} {}", scope_name(&option_place.location), app.short_path(&dir));
                text.push_line(option(n == *at, mark, &label));
            }
            if !agents.is_empty() {
                text.extend(["".into(), Line::from("Also link for (other agents can already see them)".dim())]);
                for (n, (agent, linked)) in agents.iter().enumerate() {
                    let mark = if *linked { "[x]" } else { "[ ]" };
                    text.push_line(option(n + app.places.len() == *at, mark, &agent.name));
                }
            }
            format!("Install {}", count(skills.len()))
        }
        Popup::Remove { place, names: removed, changed, force } => {
            keys = &[("enter", "remove"), ("esc", "cancel")];
            text.push_line(names(removed.iter().map(String::as_str)));
            if *changed > 0 {
                keys = &[("enter", "remove"), ("space", "choose"), ("esc", "cancel")];
                let has = if *changed == 1 { "has" } else { "have" };
                text.push_line("");
                text.push_line(format!("{} {has} local changes and will be kept, unless:", count(*changed)).yellow());
                text.push_line(option(true, if *force { "[x]" } else { "[ ]" }, "Discard local changes"));
            }
            format!("Remove {} ({})", count(removed.len()), scope_name(&app.places[*place].location))
        }
        Popup::Update { location, entries, lines } => {
            keys = &[("enter", "update"), ("esc", "cancel")];
            text.extend(lines.iter().map(|line| Line::from(clean(line))));
            format!("Update {} ({})", count(entries.len()), scope_name(location))
        }
    };

    let screen = frame.area();
    let width = (screen.width.saturating_sub(4)).min(90);
    let text = Paragraph::new(text).wrap(Wrap { trim: false });
    let height = text.line_count(width.saturating_sub(4)).saturating_add(2).min(usize::from(screen.height));
    let area = screen.centered(Constraint::Length(width), Constraint::Length(height as u16));
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Line::from(format!(" {} ", clean(&title))).style(Modifier::BOLD))
        .title_bottom(key_line(keys))
        .padding(ratatui::widgets::Padding::horizontal(1));
    frame.render_widget(Clear, area);
    frame.render_widget(text.block(block), area);
}

fn count(skills: usize) -> String {
    format!("{skills} skill{}", if skills == 1 { "" } else { "s" })
}

fn names<'a>(all: impl ExactSizeIterator<Item = &'a str>) -> Line<'static> {
    const SHOWN: usize = 12;
    let more = all.len().saturating_sub(SHOWN);
    let shown = all.take(SHOWN).collect::<Vec<_>>().join(", ");
    Line::from(clean(&if more > 0 { format!("{shown} and {more} more") } else { shown }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_tables_lose_padding_but_no_text() {
        let row = Line::from(vec!["│ ".into(), "Need      ".bold(), "│ Load     │".into()]);
        assert_eq!(fit_table(&row, 80).unwrap().to_string(), row.to_string());
        assert_eq!(fit_table(&row, 15).unwrap().to_string(), "│ Need │ Load │");
        assert!(fit_table(&Line::from("├──────────┼──────────┤"), 15).is_none());
        assert_eq!(
            fit_table(&Line::from("two  spaces in a long line"), 5).unwrap().to_string(),
            "two  spaces in a long line"
        );
    }
}
