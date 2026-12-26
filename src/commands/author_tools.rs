//! Prepare a byline independently of the submission interview.
use super::{authors, init::AnswersError};
use crate::{
    answers::Author,
    authors_book::AuthorsBook,
    cli::{AuthorsCommand, CliError},
    hub::Hub,
    output::outln,
    ui::{Terminal, Ui},
    valency_toml,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
};

pub async fn run(command: AuthorsCommand, json: bool) -> Result<(), CliError> {
    let path = Path::new("valency.toml");
    let ui = Terminal::new(command.yes());
    let list = match &command {
        AuthorsCommand::Show { .. } => valency_toml::read_authors(path)?,
        AuthorsCommand::Draft { .. } => {
            let hub = Hub::from_env()?;
            ui.activity("Finding authors in your paper...");
            let me = crate::hub::HubApi::whoami(&hub).await?;
            let book = authors::book_or_warn(AuthorsBook::open(), |line| ui.say(&line));
            let draft = authors::extract(
                &hub,
                Path::new("."),
                &me.user,
                book.as_ref().map_or(&[][..], |b| b.entries()),
                None,
            )
            .await?;
            ui.say(&authors::found_line(&draft));
            draft.authors
        }
        AuthorsCommand::Import { file, .. } => {
            let authors = read_import(file)?;
            if file.as_os_str() != "-" && super::init::packed_with_the_paper(Path::new("."), file) {
                ui.say(&format!("{} is in the paper's folder, so valency submit would send it with the paper. Move it out of the folder or add it to .hubignore.",file.display()));
            }
            authors
        }
    };
    for (i, author) in list.iter().enumerate() {
        ui.say(&format!("{}. {}", i + 1, authors::summary(author, &[])));
    }
    let mut written = false;
    if !matches!(command, AuthorsCommand::Show { .. }) {
        let existing = if path.exists() {
            valency_toml::read_authors(path).map_err(CliError::ValencyToml)?
        } else {
            Vec::new()
        };
        if existing.is_empty()
            || ui
                .confirm(
                    "Replace the saved author list with this byline? Other TOML fields are kept.",
                )
                .await?
        {
            valency_toml::set_authors(path, &list).map_err(|source| CliError::TomlWrite {
                path: path.to_owned(),
                source,
            })?;
            written = true;
            crate::git::keep_private(&ui, path);
            ui.success(
                "Saved authors to valency.toml. Run valency init to complete the submission.",
            );
        } else {
            ui.say("Kept the saved author list.");
        }
    }
    if json {
        outln!("{}", json!({"authors":list,"written":written,"path":path}));
    }
    Ok(())
}

fn read_import(file: &PathBuf) -> Result<Vec<Author>, CliError> {
    let fail = |problem: String, unreadable| {
        CliError::Answers(AnswersError::new(
            file.display().to_string(),
            problem,
            unreadable,
        ))
    };
    let bytes = if file.as_os_str() == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .read_to_end(&mut bytes)
            .map_err(|e| fail(e.to_string(), true))?;
        bytes
    } else {
        std::fs::read(file).map_err(|e| fail(e.to_string(), true))?
    };
    #[derive(Deserialize)]
    struct Wrapped {
        authors: Vec<Author>,
    }
    // Parse by shape, not as an untagged enum, so an author's own error and position survive.
    let list = if bytes.trim_ascii_start().starts_with(b"[") {
        serde_json::from_slice::<Vec<Author>>(&bytes)
    } else {
        serde_json::from_slice::<Wrapped>(&bytes).map(|w| w.authors)
    }
    .map_err(|e| fail(e.to_string(), false))?;
    if list.is_empty() {
        return Err(fail(
            "The author list must contain at least one author.".into(),
            false,
        ));
    }
    Ok(list)
}
