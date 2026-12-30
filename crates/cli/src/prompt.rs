//! Questions for people at a terminal.

use std::fmt;

use anyhow::{Result, anyhow};
use inquire::{InquireError, MultiSelect, Select};
use scil_core::{
    index::Skill,
    install::agents::Agent,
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
    Ok(Select::new(&message, choices.collect()).prompt().map_err(explain)?.skill)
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
    Ok(Select::new(question, options).with_starting_cursor(start).prompt().map_err(explain)?.0)
}

/// Chooses which agents get links. All of them are selected at first.
pub fn agents(present: Vec<&'static Agent>) -> Result<Vec<&'static Agent>> {
    struct Named(&'static Agent);
    impl fmt::Display for Named {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(&self.0.name)
        }
    }
    let all: Vec<_> = (0..present.len()).collect();
    let question = "Also link the skills for these agents? (others can already see them)";
    let options = present.into_iter().map(Named).collect();
    let chosen = MultiSelect::new(question, options).with_default(&all).prompt().map_err(explain)?;
    Ok(chosen.into_iter().map(|named| named.0).collect())
}

fn explain(error: InquireError) -> anyhow::Error {
    match error {
        InquireError::OperationCanceled | InquireError::OperationInterrupted => {
            anyhow!("cancelled; nothing was changed")
        }
        error => error.into(),
    }
}
