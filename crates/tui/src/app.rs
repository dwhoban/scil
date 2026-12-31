//! What the full-screen app shows and how keys change it. Nothing here waits or uses the network:
//! work is returned as a [`Job`], and its result comes back as a [`Message`].

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Style, Stylize},
    text::{Line, Span, Text},
};
use scil_core::{
    Result, Snapshot,
    catalogue::{self, Listing, Query},
    index::{Index, SKILL_FILE, Skill, frontmatter},
    install::{
        self, State,
        agents::{self, Agent},
    },
    library,
    lock::{LockEntry, LockFile, Policy},
    scope::{Location, Scope, default_scope},
    source::SourceSpec,
    text::{clean, version},
    update,
};

use crate::tree::{Id, Row, Tree};

/// Work to do in the background.
#[derive(Debug)]
pub enum Job {
    Open(SourceSpec),
    Preview { snapshot: Rc<Snapshot>, skill: Skill },
    Install { snapshot: Rc<Snapshot>, skills: Vec<Skill>, location: Location, agents: Vec<&'static Agent> },
    Update { location: Location, entries: Vec<LockEntry>, dry_run: bool },
    Remove { location: Location, names: Vec<String>, force: bool },
    Pin { location: Location, entries: Vec<LockEntry>, pin: bool },
    RollBack { location: Location, entries: Vec<LockEntry> },
    Compare { location: Location, entry: Box<LockEntry> },
    LoadCatalogue,
}

/// How a change to several skills went.
#[derive(Debug, Default)]
pub struct Changes {
    pub done: usize,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum Message {
    Opened(Result<Snapshot>),
    Previewed { snapshot: Rc<Snapshot>, path: String, content: Result<String> },
    Progress(Progress),
    Installed(Changes),
    Removed(Changes),
    Pinned(Changes),
    Unpinned(Changes),
    RolledBack(Changes),
    Compared { name: String, result: Result<(String, String)> },
    Catalogue(Result<(Vec<Listing>, Option<String>)>),
    Checked { location: Location, entries: Vec<LockEntry>, report: update::Report },
    Updated(update::Report),
}

#[derive(Debug, Clone)]
pub struct Progress {
    pub label: String,
    pub done: usize,
    pub total: Option<usize>,
}

impl Progress {
    pub fn new(label: impl Into<String>) -> Self {
        Self { label: label.into(), done: 0, total: None }
    }
}

/// The skills installed in one scope.
pub struct Place {
    pub location: Location,
    entries: Vec<LockEntry>,
    states: HashMap<String, State>,
    pub tree: Tree,
}

pub struct Repository {
    pub snapshot: Rc<Snapshot>,
    pub tree: Tree,
}

#[derive(Debug, Default)]
pub struct Preview {
    of: Option<(Tab, Id)>,
    pub text: Text<'static>,
    pub scroll: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Place(usize),
    Repository,
}

#[derive(Debug)]
pub enum Popup {
    Help,
    Message { title: String, lines: Vec<String> },
    Open { input: String, known: Vec<String>, at: Option<usize> },
    Search { input: String, found: Vec<usize>, at: usize },
    Install { skills: Vec<Skill>, place: usize, agents: Vec<(&'static Agent, bool)>, at: usize },
    Remove { place: usize, names: Vec<String>, changed: usize, force: bool },
    Update { location: Location, entries: Vec<LockEntry>, lines: Vec<String> },
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum Status {
    #[default]
    Quiet,
    Good(String),
    Hint(String),
    Bad(String),
}

pub struct App {
    home: PathBuf,
    pub places: Vec<Place>,
    default_place: usize,
    pub repository: Option<Repository>,
    pub tab: Tab,
    pub popup: Option<Popup>,
    pub filtering: bool,
    /// What can be searched, once it has been loaded.
    pub catalogue: Vec<Listing>,
    /// The skill to show once its repository is open.
    looking_for: Option<String>,
    pub preview: Preview,
    pub status: Status,
    /// What is running, if anything. Only one thing at a time may change skills.
    pub busy: Option<Progress>,
    pub quit: bool,
    jobs: Vec<Job>,
}

impl App {
    pub fn new(home: PathBuf, project: Location, global: Location) -> Self {
        let same = project.root == global.root;
        let default_place = usize::from(default_scope(&project, &global) == Scope::Global && !same);
        let locations = if same { vec![global] } else { vec![project, global] };
        let mut app = Self {
            home,
            places: Vec::new(),
            default_place,
            repository: None,
            tab: Tab::Place(default_place),
            popup: None,
            filtering: false,
            catalogue: Vec::new(),
            looking_for: None,
            preview: Preview::default(),
            status: Status::Quiet,
            busy: None,
            quit: false,
            jobs: Vec::new(),
        };
        app.places = locations.into_iter().map(|location| app.read_place(location, None)).collect();
        // Start where there is something to see.
        if app.places[default_place].entries.is_empty()
            && let Some(used) = app.places.iter().position(|place| !place.entries.is_empty())
        {
            app.tab = Tab::Place(used);
        }
        app.refresh_preview();
        app
    }

    /// The jobs asked for since the last call.
    pub fn take_jobs(&mut self) -> Vec<Job> {
        std::mem::take(&mut self.jobs)
    }

    fn read_place(&mut self, location: Location, old: Option<&Tree>) -> Place {
        let entries: Vec<_> = match LockFile::read(&location.lock_path()) {
            Ok(lock) => lock.skills().cloned().collect(),
            Err(error) => {
                self.status = Status::Bad(error.to_string());
                Vec::new()
            }
        };
        let state =
            |entry: &LockEntry| (entry.name.clone(), install::state(&location, entry).unwrap_or(State::Changed));
        let states: HashMap<_, _> = entries.iter().map(state).collect();
        let mut tree = Tree::new(Rc::new(library::index(&location, &entries)));
        let notes = tree.ids().filter_map(|id| {
            let note = match states[&tree.skill(id).name] {
                State::Installed => return None,
                State::Linked => "linked".dim(),
                State::Broken => "folder is gone".red(),
                State::Changed => "changed".yellow(),
                State::Missing => "files missing".red(),
            };
            Some((id, note))
        });
        tree.notes = notes.collect();
        if let Some(old) = old {
            tree.resume(old);
        }
        Place { location, entries, states, tree }
    }

    fn reload_places(&mut self) {
        for place in std::mem::take(&mut self.places) {
            let fresh = self.read_place(place.location, Some(&place.tree));
            self.places.push(fresh);
        }
        self.mark_installed();
        self.preview.of = None;
        self.refresh_preview();
    }

    /// Notes which of the open repository's skills are installed already.
    fn mark_installed(&mut self) {
        let Some(Repository { snapshot, tree }) = &mut self.repository else { return };
        let mut notes = HashMap::new();
        for id in tree.ids() {
            let skill = tree.skill(id);
            let is_this = |e: &&LockEntry| e.name == skill.name && e.source.path == skill.path;
            let holds = |place: &&Place| {
                place.entries.iter().filter(is_this).any(|e| snapshot.repo.is_source_of(e, &place.location))
            };
            let scopes: Vec<_> = self.places.iter().filter(holds).map(|place| scope_name(&place.location)).collect();
            if !scopes.is_empty() {
                notes.insert(id, format!("installed: {}", scopes.join(", ")).green());
            }
        }
        tree.notes = notes;
    }

    pub fn tree(&self) -> Option<&Tree> {
        match self.tab {
            Tab::Place(place) => Some(&self.places[place].tree),
            Tab::Repository => self.repository.as_ref().map(|repository| &repository.tree),
        }
    }

    pub fn tree_mut(&mut self) -> Option<&mut Tree> {
        match self.tab {
            Tab::Place(place) => Some(&mut self.places[place].tree),
            Tab::Repository => self.repository.as_mut().map(|repository| &mut repository.tree),
        }
    }

    /// A path as people write it, with `~` for the home directory.
    pub fn short_path(&self, path: &Path) -> String {
        let real_home = self.places.last().map(|place| place.location.root.as_path());
        let short = real_home.into_iter().chain([self.home.as_path()]).find_map(|home| path.strip_prefix(home).ok());
        short.map_or_else(|| path.display().to_string(), |rest| format!("~/{}", rest.display()))
    }

    pub fn tabs(&self) -> Vec<Tab> {
        let places = (0..self.places.len()).map(Tab::Place);
        places.chain(self.repository.as_ref().map(|_| Tab::Repository)).collect()
    }

    // ---- Keys ----

    pub fn press(&mut self, key: KeyEvent) {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        if control && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if let Some(popup) = self.popup.take() {
            self.press_in_popup(popup, key.code);
            return;
        }
        self.status = Status::Quiet;
        if self.filtering {
            self.press_in_filter(key.code, control);
        } else if control || key.modifiers.contains(KeyModifiers::ALT) {
            match key.code {
                KeyCode::Char('d') => self.scroll(10),
                KeyCode::Char('u') => self.scroll(-10),
                _ => {}
            }
        } else {
            self.press_command(key);
        }
        self.refresh_preview();
    }

    fn press_command(&mut self, key: KeyEvent) {
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.popup = Some(Popup::Help),
            KeyCode::Char('/') => self.filtering = true,
            KeyCode::Char('o') => self.ask_for_repository(),
            KeyCode::Char('s') => self.search(),
            KeyCode::Char('J') => self.scroll(3),
            KeyCode::Char('K') => self.scroll(-3),
            KeyCode::Down if shift => self.scroll(3),
            KeyCode::Up if shift => self.scroll(-3),
            KeyCode::Tab => self.next_tab(1),
            KeyCode::BackTab => self.next_tab(self.tabs().len() - 1),
            KeyCode::Char(c @ '1'..='9') => {
                if let Some(tab) = self.tabs().get(c as usize - '1' as usize) {
                    self.tab = *tab;
                }
            }
            KeyCode::Char('a') => {
                if let Some(tree) = self.tree_mut() {
                    tree.toggle_all();
                }
            }
            KeyCode::Char('i') | KeyCode::Enter if self.tab == Tab::Repository => self.ask_to_install(),
            KeyCode::Char('i') => self.hint("Press o to open a repository, then i to install from it."),
            KeyCode::Char('u') => self.check_for_updates(),
            KeyCode::Char('p') => self.toggle_pins(),
            KeyCode::Char('b') => self.roll_back(),
            KeyCode::Char('d') => self.compare(),
            KeyCode::Char('x') | KeyCode::Delete => self.ask_to_remove(),
            KeyCode::Esc => {
                if let Some(tree) = self.tree_mut() {
                    tree.filter(String::clear);
                }
            }
            code => {
                let code = match code {
                    KeyCode::Char('j') => KeyCode::Down,
                    KeyCode::Char('k') => KeyCode::Up,
                    KeyCode::Char('h') => KeyCode::Left,
                    KeyCode::Char('l') => KeyCode::Right,
                    KeyCode::Char('g') => KeyCode::Home,
                    KeyCode::Char('G') => KeyCode::End,
                    code => code,
                };
                if let Some(tree) = self.tree_mut() {
                    tree.navigate(code);
                }
            }
        }
    }

    fn press_in_filter(&mut self, code: KeyCode, control: bool) {
        match code {
            KeyCode::Enter | KeyCode::Tab => self.filtering = false,
            KeyCode::Esc => {
                self.filtering = false;
                self.tree_mut().into_iter().for_each(|tree| tree.filter(String::clear));
            }
            code => {
                let Some(tree) = self.tree_mut() else { return };
                match code {
                    KeyCode::Char('u') if control => tree.filter(String::clear),
                    KeyCode::Backspace => tree.filter(|query| {
                        query.pop();
                    }),
                    // Skills never have spaces in their names, so space can go on ticking.
                    code if tree.navigate(code) => {}
                    KeyCode::Char(c) if !control => tree.filter(|query| query.push(c)),
                    _ => {}
                }
            }
        }
    }

    /// `popup` stays open unless a key closes it.
    fn press_in_popup(&mut self, mut popup: Popup, code: KeyCode) {
        if code == KeyCode::Esc {
            return;
        }
        self.status = Status::Quiet;
        match (&mut popup, code) {
            (Popup::Help | Popup::Message { .. }, _) => return,

            (Popup::Open { input, known, at }, KeyCode::Enter) => {
                let text = at.and_then(|at| known.get(at)).unwrap_or(input).trim().to_owned();
                match text.parse::<SourceSpec>() {
                    Ok(source) => return self.open(source),
                    Err(error) => self.status = Status::Bad(error.to_string()),
                }
            }
            (Popup::Open { known, at, .. }, KeyCode::Down) if !known.is_empty() => {
                *at = Some(at.map_or(0, |at| (at + 1).min(known.len() - 1)));
            }
            (Popup::Open { at, .. }, KeyCode::Up) => *at = at.and_then(|at| at.checked_sub(1)),
            (Popup::Open { input, at, .. }, KeyCode::Backspace) => {
                *at = None;
                input.pop();
            }
            (Popup::Open { input, at, .. }, KeyCode::Char(c)) => {
                *at = None;
                input.push(c);
            }

            (Popup::Search { found, at, .. }, KeyCode::Enter) => {
                let Some(listing) = found.get(*at).map(|n| &self.catalogue[*n]) else {
                    self.popup = Some(popup);
                    return;
                };
                let name = listing.name.clone();
                match listing.source.parse::<SourceSpec>() {
                    Ok(source) => {
                        self.looking_for = Some(name);
                        return self.open(source);
                    }
                    Err(error) => self.status = Status::Bad(error.to_string()),
                }
            }
            (Popup::Search { found, at, .. }, KeyCode::Down) => *at = (*at + 1).min(found.len().saturating_sub(1)),
            (Popup::Search { at, .. }, KeyCode::Up) => *at = at.saturating_sub(1),
            (Popup::Search { input, found, at }, KeyCode::Backspace | KeyCode::Char(_)) => {
                match code {
                    KeyCode::Char(c) => input.push(c),
                    _ => drop(input.pop()),
                }
                *found = self.matches(input);
                *at = 0;
            }

            (Popup::Install { .. }, KeyCode::Enter) => return self.install(popup),
            (Popup::Install { agents, at, .. }, KeyCode::Down) => {
                *at = (*at + 1).min(self.places.len() + agents.len() - 1);
            }
            (Popup::Install { at, .. }, KeyCode::Up) => *at = at.saturating_sub(1),
            (Popup::Install { place, agents, at, .. }, KeyCode::Char(' ')) => {
                if *at < self.places.len() {
                    *place = *at;
                    *agents = self.agents_to_link(*place);
                } else if let Some((_, linked)) = agents.get_mut(*at - self.places.len()) {
                    *linked = !*linked;
                }
            }

            (Popup::Remove { changed: 1.., force, .. }, KeyCode::Char(' ')) => *force = !*force,
            (Popup::Remove { place, names, force, .. }, KeyCode::Enter) => {
                let location = self.places[*place].location.clone();
                let job = Job::Remove { location, names: std::mem::take(names), force: *force };
                return self.start("Removing", job);
            }

            (Popup::Update { location, entries, .. }, KeyCode::Enter) => {
                let (location, entries) = (location.clone(), std::mem::take(entries));
                return self.start("Updating", Job::Update { location, entries, dry_run: false });
            }
            _ => {}
        }
        self.popup = Some(popup);
    }

    // ---- Actions ----

    fn hint(&mut self, text: &str) {
        self.status = Status::Hint(text.to_owned());
    }

    fn start(&mut self, label: &str, job: Job) {
        self.status = Status::Quiet;
        self.busy = Some(Progress::new(label));
        self.jobs.push(job);
    }

    fn is_busy(&mut self) -> bool {
        if let Some(busy) = &self.busy {
            let text = format!("{} is not finished yet.", busy.label);
            self.hint(&text);
        }
        self.busy.is_some()
    }

    fn next_tab(&mut self, step: usize) {
        let tabs = self.tabs();
        let at = tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0);
        self.tab = tabs[(at + step) % tabs.len()];
    }

    fn ask_for_repository(&mut self) {
        if self.is_busy() {
            return;
        }
        let mut known: Vec<_> =
            self.places.iter().flat_map(|place| &place.entries).map(|entry| entry.source.id.clone()).collect();
        known.sort();
        known.dedup();
        self.popup = Some(Popup::Open { input: String::new(), known, at: None });
    }

    fn search(&mut self) {
        if self.is_busy() {
            return;
        }
        if self.catalogue.is_empty() {
            return self.start("Loading the catalogue", Job::LoadCatalogue);
        }
        let found = self.matches("");
        self.popup = Some(Popup::Search { input: String::new(), found, at: 0 });
    }

    /// The best matches, as positions in the catalogue.
    fn matches(&self, text: &str) -> Vec<usize> {
        let query = Query { text: text.to_owned(), ..Query::default() };
        let found = catalogue::search(&self.catalogue, &query).into_iter().take(12);
        found.filter_map(|listing| self.catalogue.iter().position(|other| std::ptr::eq(other, listing))).collect()
    }

    fn open(&mut self, source: SourceSpec) {
        let label = format!("Opening {}", source.repo);
        self.start(&label, Job::Open(source));
    }

    /// The ticked skills, or else the one under the cursor.
    fn chosen(&mut self) -> Vec<Skill> {
        let Some(tree) = self.tree() else { return vec![] };
        let picked = tree.picked();
        if !picked.is_empty() {
            return picked.into_iter().map(|id| tree.skill(id).clone()).collect();
        }
        match tree.current() {
            Some(Row::Skill(id)) => vec![tree.skill(id).clone()],
            Some(_) => {
                self.hint("Press space to select this whole group first.");
                vec![]
            }
            None => vec![],
        }
    }

    fn agents_to_link(&self, place: usize) -> Vec<(&'static Agent, bool)> {
        let location = &self.places[place].location;
        let present = agents::all().iter().filter(|agent| agent.is_present(&self.home));
        present.filter(|agent| matches!(agent.link_dir(location), Ok(Some(_)))).map(|agent| (agent, true)).collect()
    }

    fn ask_to_install(&mut self) {
        if self.is_busy() {
            return;
        }
        let skills = self.chosen();
        if !skills.is_empty() {
            let place = self.default_place;
            self.popup = Some(Popup::Install { skills, place, agents: self.agents_to_link(place), at: place });
        }
    }

    fn install(&mut self, popup: Popup) {
        let (Popup::Install { skills, place, agents, .. }, Some(repository)) = (popup, &self.repository) else {
            return;
        };
        let snapshot = repository.snapshot.clone();
        let location = self.places[place].location.clone();
        let linked = agents.into_iter().filter(|(_, linked)| *linked).map(|(agent, _)| agent);
        let agents = agents::find(agents::DEFAULT).into_iter().chain(linked).collect();
        self.start("Installing", Job::Install { snapshot, skills, location, agents });
    }

    fn check_for_updates(&mut self) {
        let Tab::Place(place) = self.tab else {
            return self.hint("Updates are for installed skills. Press tab to switch.");
        };
        if self.is_busy() {
            return;
        }
        let Place { location, entries, tree, .. } = &self.places[place];
        let ticked: Vec<_> = tree.picked().into_iter().map(|id| &tree.skill(id).name).collect();
        let wanted = |entry: &&LockEntry| ticked.is_empty() || ticked.contains(&&entry.name);
        let entries: Vec<_> = entries.iter().filter(wanted).cloned().collect();
        if entries.is_empty() {
            return self.hint("Nothing is installed here.");
        }
        let job = Job::Update { location: location.clone(), entries, dry_run: true };
        self.start("Checking for updates", job);
    }

    /// The entries of the chosen installed skills. Explains itself if there are none.
    fn chosen_entries(&mut self) -> Option<(Location, Vec<LockEntry>)> {
        let Tab::Place(place) = self.tab else {
            self.hint("That is for installed skills. Press tab to switch.");
            return None;
        };
        if self.is_busy() {
            return None;
        }
        let names: Vec<_> = self.chosen().into_iter().map(|skill| skill.name).collect();
        let Place { location, entries, .. } = &self.places[place];
        let entries: Vec<_> = entries.iter().filter(|entry| names.contains(&entry.name)).cloned().collect();
        (!entries.is_empty()).then(|| (location.clone(), entries))
    }

    /// Unpins the chosen skills if all of them are pinned, or else pins them.
    fn toggle_pins(&mut self) {
        if let Some((location, entries)) = self.chosen_entries() {
            let pin = entries.iter().any(|entry| entry.policy == Policy::Auto);
            self.start(if pin { "Pinning" } else { "Unpinning" }, Job::Pin { location, entries, pin });
        }
    }

    fn roll_back(&mut self) {
        if let Some((location, entries)) = self.chosen_entries() {
            self.start("Rolling back", Job::RollBack { location, entries });
        }
    }

    fn compare(&mut self) {
        let Some((location, mut entries)) = self.chosen_entries() else { return };
        if entries.len() > 1 {
            return self.hint("Select one skill to compare.");
        }
        self.start("Comparing", Job::Compare { location, entry: Box::new(entries.remove(0)) });
    }

    /// Shows changes in place of the preview, until the cursor moves.
    fn show_changes(&mut self, name: &str, result: Result<(String, String)>) {
        let (changes, version) = match result {
            Ok(found) => found,
            Err(error) => return self.status = Status::Bad(error.to_string()),
        };
        if changes.is_empty() {
            return self.status = Status::Good(format!("{name} is the same in {version}"));
        }
        let mut text = Text::from(clean(&format!("{name}: changes in {version}")).bold());
        text.push_line("");
        for line in changes.lines() {
            let shown = clean(&line.replace('\t', "    "));
            text.push_line(match line.as_bytes().first() {
                Some(b'+') => shown.green(),
                Some(b'-') => shown.red(),
                Some(b'@') => shown.cyan(),
                _ => shown.into(),
            });
        }
        self.preview.text = text;
        self.preview.scroll = 0;
    }

    fn ask_to_remove(&mut self) {
        let Tab::Place(place) = self.tab else {
            return self.hint("To remove skills, press tab to switch to the installed ones.");
        };
        if self.is_busy() {
            return;
        }
        let names: Vec<_> = self.chosen().into_iter().map(|skill| skill.name).collect();
        if !names.is_empty() {
            let states = &self.places[place].states;
            let changed = names.iter().filter(|name| states.get(*name) == Some(&State::Changed)).count();
            self.popup = Some(Popup::Remove { place, names, changed, force: false });
        }
    }

    // ---- Results ----

    pub fn receive(&mut self, message: Message) {
        match message {
            Message::Progress(progress) => {
                if self.busy.is_some() {
                    self.busy = Some(progress);
                }
                return;
            }
            Message::Previewed { snapshot, path, content } => return self.show_preview(&snapshot, &path, content),
            _ => self.busy = None,
        }
        match message {
            Message::Opened(Ok(snapshot)) => self.show_repository(snapshot),
            Message::Opened(Err(error)) => {
                self.looking_for = None;
                self.status = Status::Bad(error.to_string());
            }
            Message::Catalogue(Err(error)) => self.status = Status::Bad(error.to_string()),
            Message::Catalogue(Ok((listings, warning))) => {
                if listings.is_empty() {
                    return self.hint("The catalogue is empty.");
                }
                self.catalogue = listings;
                self.search();
                self.status = warning.map_or(Status::Quiet, Status::Hint);
            }
            Message::Installed(changes) => self.finish("installed", changes),
            Message::Removed(changes) => self.finish("removed", changes),
            Message::Pinned(changes) => self.finish("pinned", changes),
            Message::Unpinned(changes) => self.finish("unpinned", changes),
            Message::RolledBack(changes) => self.finish("rolled back", changes),
            Message::Compared { name, result } => self.show_changes(&name, result),
            Message::Checked { location, entries, report } => self.offer_updates(location, entries, report),
            Message::Updated(report) => {
                let done = report.skills.iter().filter(|skill| skill.status == update::Status::Updated).count();
                let errors = report.skills.into_iter().filter_map(|skill| skill.error).collect();
                self.finish("updated", Changes { done, errors, warnings: report.warnings });
            }
            Message::Progress(_) | Message::Previewed { .. } => {}
        }
    }

    fn show_repository(&mut self, snapshot: Snapshot) {
        let warnings = snapshot.warnings();
        self.status = match warnings.as_slice() {
            [] => Status::Quiet,
            [only] => Status::Hint(only.clone()),
            [first, rest @ ..] => Status::Hint(format!("{first} (and {} more warnings)", rest.len())),
        };
        let tree = Tree::new(Rc::new(Index { groups: snapshot.index.groups.clone(), ..Index::default() }));
        self.repository = Some(Repository { snapshot: Rc::new(snapshot), tree });
        self.tab = Tab::Repository;
        self.filtering = false;
        self.preview.of = None;
        if let (Some(name), Some(repository)) = (self.looking_for.take(), &mut self.repository) {
            repository.tree.filter(|query| query.push_str(&name));
        }
        self.mark_installed();
        self.refresh_preview();
    }

    fn finish(&mut self, verb: &str, changes: Changes) {
        for tree in self.places.iter_mut().map(|p| &mut p.tree).chain(self.repository.as_mut().map(|r| &mut r.tree)) {
            tree.ticked.clear();
        }
        self.reload_places();
        let Changes { done, errors, warnings } = changes;
        let summary = format!("{verb} {done} skill{}", if done == 1 { "" } else { "s" });
        self.status = if errors.is_empty() { Status::Good(summary.clone()) } else { Status::Bad(summary.clone()) };
        if !errors.is_empty() || !warnings.is_empty() {
            let title = if errors.is_empty() { summary } else { format!("{summary}, {} failed", errors.len()) };
            self.popup = Some(Popup::Message { title, lines: errors.into_iter().chain(warnings).collect() });
        }
    }

    fn offer_updates(&mut self, location: Location, mut entries: Vec<LockEntry>, report: update::Report) {
        let new: Vec<_> = report.skills.iter().filter(|skill| skill.status == update::Status::Updated).collect();
        let problems = report.skills.iter().filter_map(|skill| skill.error.as_ref()).chain(&report.warnings);
        let mut problems: Vec<_> = problems.cloned().collect();
        problems.dedup();
        if new.is_empty() {
            self.status = Status::Good("everything is up to date".into());
            if !problems.is_empty() {
                self.status = Status::Quiet;
                self.popup = Some(Popup::Message { title: "No updates".into(), lines: problems });
            }
            return;
        }
        entries.retain(|entry| new.iter().any(|skill| skill.name == entry.name));
        let mut lines: Vec<_> = new.iter().map(|skill| skill.summary()).collect();
        lines.extend(problems.into_iter().map(|problem| format!("! {problem}")));
        self.popup = Some(Popup::Update { location, entries, lines });
    }

    // ---- Preview ----

    fn scroll(&mut self, by: i16) {
        self.preview.scroll = self.preview.scroll.saturating_add_signed(by);
    }

    /// Shows the skill under the cursor, if that is not what is shown already.
    fn refresh_preview(&mut self) {
        let current = self.tree().and_then(Tree::current);
        let Some(Row::Skill(id)) = current else {
            self.preview = Preview { text: self.describe_group(current), ..Preview::default() };
            return;
        };
        let of = Some((self.tab, id));
        if self.preview.of == of {
            return;
        }
        let mut text = self.describe_skill(id);
        match self.tab {
            Tab::Place(place) => {
                let place = &self.places[place];
                let file = place.location.skills_dir().join(&place.tree.skill(id).name).join(SKILL_FILE);
                if let Ok(content) = fs::read(file) {
                    text.extend(render(&String::from_utf8_lossy(&content)));
                }
            }
            Tab::Repository => {
                if let Some(Repository { snapshot, tree }) = &self.repository {
                    self.jobs.push(Job::Preview { snapshot: snapshot.clone(), skill: tree.skill(id).clone() });
                }
            }
        }
        self.preview = Preview { of, text, scroll: 0 };
    }

    /// Adds a downloaded SKILL.md, unless the cursor has moved on.
    fn show_preview(&mut self, snapshot: &Rc<Snapshot>, path: &str, content: Result<String>) {
        let (Some((Tab::Repository, id)), Some(repository)) = (self.preview.of, &self.repository) else { return };
        if !Rc::ptr_eq(snapshot, &repository.snapshot) || repository.tree.skill(id).path != path {
            return;
        }
        let mut text = self.describe_skill(id);
        match content {
            Ok(content) => text.extend(render(&content)),
            Err(error) => text.push_line(clean(&error.to_string()).red()),
        }
        self.preview.text = text;
    }

    fn describe_group(&self, row: Option<Row>) -> Text<'static> {
        let (Some(tree), Some(Row::Group(group))) = (self.tree(), row) else { return Text::default() };
        let group = &tree.index().groups[group];
        let mut text = Text::from(clean(&group.name).bold());
        if let Some(description) = &group.description {
            text.extend(["".into(), Line::from(clean(description))]);
        }
        text
    }

    fn describe_skill(&self, id: Id) -> Text<'static> {
        let Some(tree) = self.tree() else { return Text::default() };
        let skill = tree.skill(id);
        let mut text = Text::from(clean(&skill.name).bold());
        match self.tab {
            Tab::Place(place) => {
                let place = &self.places[place];
                if let Some(entry) = place.entries.iter().find(|entry| entry.name == skill.name) {
                    let pinned = if entry.policy == Policy::Pin { ", pinned" } else { "" };
                    let version = version(&entry.reference, &entry.commit);
                    text.push_line(clean(&format!("{} {version}{pinned}", entry.source.id)).dim());
                    text.push_line(clean(&format!("for {}", entry.targets.join(", "))).dim());
                    if !entry.tags.is_empty() {
                        text.push_line(clean(&format!("tags: {}", entry.tags.join(", "))).dim());
                    }
                }
            }
            Tab::Repository => text.push_line(clean(&skill.path).dim()),
        }
        if let Some(description) = &skill.description {
            text.extend(["".into(), Line::from(clean(description)).italic()]);
        }
        text.push_line("");
        text
    }
}

pub fn scope_name(location: &Location) -> &'static str {
    if location.scope == Scope::Project { "project" } else { "global" }
}

/// Turns the body of a SKILL.md into styled text that no longer borrows from it.
fn render(content: &str) -> Text<'static> {
    // Terminals and ratatui disagree on how wide a tab is.
    let body = clean(&frontmatter::body(content).replace('\t', "    "));
    let text = tui_markdown::from_str(&body);
    let own = |line: Line<'_>| {
        let spans = line.spans.into_iter().map(|span| Span::styled(span.content.into_owned(), span.style));
        Line::from(spans.collect::<Vec<_>>()).style(line.style)
    };
    Text::from(text.lines.into_iter().map(own).collect::<Vec<_>>()).style(Style::new())
}

#[cfg(test)]
mod tests {
    use ratatui::{Terminal, backend::TestBackend};
    use scil_core::{
        index::{Group, GroupKind},
        store::Tree as Files,
    };

    use super::*;
    use crate::view;

    const COMMIT: &str = "1111111111111111111111111111111111111111";

    /// Installs skills by hand, as `scil add` would.
    fn install(root: &Path, names: &[&str]) {
        let entries = names.iter().map(|name| {
            let dir = root.join(".agents/skills").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join(SKILL_FILE), format!("---\ndescription: About {name}\n---\n# Using {name}\n")).unwrap();
            let hash = install::installed_hash(&dir).unwrap();
            format!(
                r#"{{"kind":"skill","name":"{name}","source":{{"kind":"github","id":"o/r","path":"skills/{name}"}},
                "ref":"v1.0.0","commit":"{COMMIT}","policy":"auto","contentHash":"{hash}","targets":["opencode"],
                "installedAt":""}}"#
            )
        });
        let lock = format!(r#"{{"version":1,"entries":[{}]}}"#, entries.collect::<Vec<_>>().join(","));
        fs::write(root.join(".agents/skills.lock.json"), lock).unwrap();
    }

    fn app(home: &Path) -> App {
        let project = home.join("project");
        fs::create_dir_all(project.join(".git")).unwrap();
        let place = |scope, root: &Path| Location { scope, root: root.to_owned() };
        App::new(home.to_owned(), place(Scope::Project, &project), place(Scope::Global, home))
    }

    fn snapshot(names: &[&str]) -> Snapshot {
        let skill = |name: &&str| Skill {
            name: (*name).into(),
            description: Some(format!("About {name}")),
            path: format!("skills/{name}"),
            category: None,
            duplicate: false,
            preferred: false,
        };
        let group = Group {
            name: "pack".into(),
            kind: GroupKind::Plugin,
            path: String::new(),
            description: None,
            skills: names.iter().map(skill).collect(),
        };
        Snapshot {
            files: "o/r".parse::<SourceSpec>().unwrap().repo,
            repo: "o/r".parse::<SourceSpec>().unwrap().repo,
            reference: "v1.1.0".into(),
            pinned: false,
            tree: Files { commit: COMMIT.into(), entries: vec![] },
            index: Index { groups: vec![group], ..Index::default() },
            stale: None,
        }
    }

    fn press(app: &mut App, keys: &str) {
        for key in keys.chars() {
            let code = match key {
                '↓' => KeyCode::Down,
                '↑' => KeyCode::Up,
                '⏎' => KeyCode::Enter,
                '⎋' => KeyCode::Esc,
                '⇥' => KeyCode::Tab,
                c => KeyCode::Char(c),
            };
            app.press(code.into());
        }
    }

    fn screen(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|frame| view::draw(app, frame, 0)).unwrap();
        terminal.backend().to_string()
    }

    #[test]
    fn shows_installed_skills_and_removes_the_chosen_one() {
        let home = tempfile::tempdir().unwrap();
        install(&home.path().join("project"), &["one", "two"]);
        let mut app = app(home.path());
        fs::write(home.path().join("project/.agents/skills/two/SKILL.md"), "mine").unwrap();
        app.reload_places();
        press(&mut app, "↓");
        let text = screen(&mut app);
        for expected in ["Project (2)", "Global (0)", "o/r", "two  changed", "o/r v1.0.0", "Using one"] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }

        press(&mut app, "↑x");
        assert!(app.popup.is_none(), "a whole group is never assumed");
        press(&mut app, " x");
        let text = screen(&mut app);
        assert!(text.contains("Remove 2 skills (project)") && text.contains("1 skill has local changes"), "{text}");
        press(&mut app, "⎋");
        assert!(app.take_jobs().is_empty(), "cancelling does nothing");
        press(&mut app, "x ⏎");
        let jobs = app.take_jobs();
        assert!(matches!(&jobs[..], [Job::Remove { names, force: true, .. }] if names.len() == 2), "{jobs:?}");

        press(&mut app, "x");
        assert!(app.popup.is_none(), "one change at a time");
        fs::remove_dir_all(home.path().join("project/.agents")).unwrap();
        app.receive(Message::Removed(Changes { done: 2, ..Changes::default() }));
        let text = screen(&mut app);
        assert!(text.contains("removed 2 skills") && text.contains("No skills are installed here"), "{text}");
    }

    #[test]
    fn opens_a_repository_and_installs_from_it() {
        let home = tempfile::tempdir().unwrap();
        install(home.path(), &["one"]);
        fs::create_dir(home.path().join(".claude")).unwrap();
        let mut app = app(home.path());
        // Long enough that its path has to wrap.
        app.places[0].location.root = PathBuf::from(format!("/{}", "long/".repeat(30)));
        assert_eq!(app.tab, Tab::Place(1), "starts where there are skills");

        press(&mut app, "obad⏎");
        assert!(screen(&mut app).contains("invalid source"));
        press(&mut app, "⎋o↓⏎");
        assert!(matches!(&app.take_jobs()[..], [Job::Open(source)] if source.repo.to_string() == "o/r"));
        app.receive(Message::Opened(Ok(snapshot(&["one", "two"]))));
        let text = screen(&mut app);
        assert!(text.contains("3 o/r v1.1.0 (2)") && text.contains("one  installed: global"), "{text}");

        press(&mut app, "/tw");
        assert!(matches!(app.take_jobs().last(), Some(Job::Preview { skill, .. }) if skill.name == "two"));
        let snapshot = app.repository.as_ref().unwrap().snapshot.clone();
        let content = Ok("---\nname: two\n---\n# Two\n\u{1b}[31mtext".to_owned());
        app.receive(Message::Previewed { snapshot, path: "skills/two".into(), content });
        let text = screen(&mut app);
        assert!(text.contains("# Two") && !text.contains('\u{1b}') && !text.contains("name: two"), "{text}");

        press(&mut app, "⏎i");
        let text = screen(&mut app);
        assert!(text.contains("Install 1 skill") && text.contains("(•) project"), "{text}");
        assert!(text.contains("[x] Claude Code"), "{text}");
        press(&mut app, "↓ ↓ ⏎"); // global, without Claude Code
        let jobs = app.take_jobs();
        let [Job::Install { skills, location, agents, .. }] = &jobs[..] else { panic!("{jobs:?}") };
        assert_eq!((skills.len(), location.scope, agents.len()), (1, Scope::Global, 1));
    }

    #[test]
    fn a_late_preview_is_dropped() {
        let home = tempfile::tempdir().unwrap();
        let mut app = app(home.path());
        app.receive(Message::Opened(Ok(snapshot(&["one", "two"]))));
        press(&mut app, "↓↓");
        let snapshot = app.repository.as_ref().unwrap().snapshot.clone();
        app.receive(Message::Previewed { snapshot, path: "skills/one".into(), content: Ok("late".into()) });
        assert!(!screen(&mut app).contains("late"));
    }

    #[test]
    fn updates_are_shown_before_they_are_made() {
        let home = tempfile::tempdir().unwrap();
        install(&home.path().join("project"), &["one", "two"]);
        let mut app = app(home.path());
        press(&mut app, "u");
        let jobs = app.take_jobs();
        let [Job::Update { location, entries, dry_run: true }] = &jobs[..] else { panic!("{jobs:?}") };
        let version = |reference: &str| update::Version { reference: reference.into(), commit: COMMIT.into() };
        let outcome = update::Outcome {
            name: "two".into(),
            source: "o/r".into(),
            status: update::Status::Updated,
            from: version("v1.0.0"),
            to: Some(version("v1.1.0")),
            error: None,
        };
        let report = update::Report { skills: vec![outcome], warnings: vec![] };
        app.receive(Message::Checked { location: location.clone(), entries: entries.clone(), report });
        let text = screen(&mut app);
        assert!(text.contains("Update 1 skill") && text.contains("two  v1.0.0 → v1.1.0"), "{text}");
        press(&mut app, "⏎");
        assert!(matches!(&app.take_jobs()[..], [Job::Update { entries, dry_run: false, .. }] if entries.len() == 1));
    }

    #[test]
    fn pins_compares_and_rolls_back() {
        let home = tempfile::tempdir().unwrap();
        install(&home.path().join("project"), &["one", "two"]);
        let mut app = app(home.path());
        press(&mut app, "p");
        assert!(app.take_jobs().is_empty(), "a whole group is never assumed");
        press(&mut app, "↓p");
        assert!(matches!(&app.take_jobs()[..], [Job::Pin { entries, pin: true, .. }] if entries[0].name == "one"));
        app.receive(Message::Pinned(Changes { done: 1, ..Changes::default() }));
        press(&mut app, "b");
        assert!(matches!(&app.take_jobs()[..], [Job::RollBack { entries, .. }] if entries.len() == 1));
        app.receive(Message::RolledBack(Changes { errors: vec!["no earlier version".into()], ..Changes::default() }));
        press(&mut app, "⎋d");
        assert!(matches!(&app.take_jobs()[..], [Job::Compare { entry, .. }] if entry.name == "one"));
        let result = Ok(("+new line\n".to_owned(), "v1.1.0".to_owned()));
        app.receive(Message::Compared { name: "one".into(), result });
        let text = screen(&mut app);
        assert!(text.contains("one: changes in v1.1.0") && text.contains("+new line"), "{text}");
        press(&mut app, "↓");
        assert!(!screen(&mut app).contains("+new line"));
    }

    #[test]
    fn searches_and_opens_what_it_finds() {
        let home = tempfile::tempdir().unwrap();
        let mut app = app(home.path());
        press(&mut app, "s");
        assert!(matches!(&app.take_jobs()[..], [Job::LoadCatalogue]));
        let listing = |name: &str| Listing {
            name: name.into(),
            source: format!("o/r#skills/{name}"),
            description: format!("About {name}"),
            ..Listing::default()
        };
        app.receive(Message::Catalogue(Ok((vec![listing("one"), listing("two")], None))));
        press(&mut app, "tw");
        let text = screen(&mut app);
        assert!(text.contains("two") && text.contains("o/r#skills/two") && !text.contains("skills/one"), "{text}");
        press(&mut app, "zz⏎");
        assert!(app.take_jobs().is_empty() && app.popup.is_some(), "nothing matches");
        app.popup = None;
        press(&mut app, "stwo⏎");
        assert!(matches!(&app.take_jobs()[..], [Job::Open(source)] if source.repo.to_string() == "o/r"));
        app.receive(Message::Opened(Ok(snapshot(&["one", "two"]))));
        let text = screen(&mut app);
        assert!(text.contains("/ two") && !text.contains("  one"), "{text}");
    }

    #[test]
    fn draws_at_any_size() {
        let home = tempfile::tempdir().unwrap();
        install(&home.path().join("project"), &["one"]);
        let mut app = app(home.path());
        app.receive(Message::Opened(Ok(snapshot(&["one", "two"]))));
        for keys in ["", "↓", "/", "⎋?", "⎋o", "⎋i", "⎋⇥"] {
            press(&mut app, keys);
            for (width, height) in [(1, 1), (5, 3), (20, 6), (60, 30), (200, 60)] {
                let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
                terminal.draw(|frame| view::draw(&mut app, frame, 0)).unwrap();
            }
        }
    }
}
