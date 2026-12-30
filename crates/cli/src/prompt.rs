//! Questions for people at a terminal.

use std::fmt;

use anyhow::Result;
use inquire::Select;
use scil_core::{
    index::Skill,
    scope::{Location, Scope},
};

use crate::output::clean;

struct Choice<'a> {
    skill: &'a Skill,
    label: String,
}

impl fmt::Display for Choice<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label)
    }
}

/// Chooses between copies with the same name. `copies` has the suggested one first.
pub fn copy(copies: Vec<&Skill>) -> Result<&Skill> {
    let message = format!("There are {} copies of {}. Which one?", copies.len(), copies[0].name);
    let choices = copies.into_iter().map(|skill| {
        let note = if skill.preferred { " (suggested)" } else { "" };
        Choice { skill, label: clean(&format!("{}{note}", skill.path)) }
    });
    Ok(Select::new(&message, choices.collect()).prompt()?.skill)
}

pub fn scope(question: &str, project: Location, global: Location, default: Scope) -> Result<Location> {
    struct Place(Location, &'static str);
    impl fmt::Display for Place {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{} ({})", self.1, self.0.skills_dir().display())
        }
    }
    let options = vec![Place(project, "Project"), Place(global, "Global")];
    let start = usize::from(default == Scope::Global);
    Ok(Select::new(question, options).with_starting_cursor(start).prompt()?.0)
}
