use std::path::Path;

use crate::answers::{Answers, StalePdf};
use crate::cli::CliError;
use crate::paper::{self, By, Choice, Chosen, Proposal, StaleFrom, Survey};
use crate::ui::Ui;
use crate::valency_toml;

pub const WHY_PDF: &str = "Prefer submitting PDFs over LaTeX files where possible.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assessment {
    Settled(Option<Chosen>),
    Proposed(Proposal),
    Stale { chosen: Chosen, newer: String },
}

pub fn assess(
    root: &Path,
    flag: Option<Choice>,
    answers: &Answers,
) -> Result<Assessment, CliError> {
    let chosen = match paper::chosen(flag, answers).map_err(CliError::Paper)? {
        Some(chosen) if chosen.by == By::Flag => return Ok(Assessment::Settled(Some(chosen))),
        Some(
            chosen @ Chosen {
                choice: Choice::Tex(_),
                ..
            },
        ) => return Ok(Assessment::Settled(Some(chosen))),
        chosen => chosen,
    };
    let listing = paper::list_uncapped(root)?;
    let survey = Survey::of(root, &listing)?;
    let Some(chosen) = chosen else {
        return Ok(match paper::proposal(root, &listing, &survey) {
            Some(proposal) => Assessment::Proposed(proposal),
            None => Assessment::Settled(None),
        });
    };
    let chosen = Chosen {
        choice: paper::check(root, &listing, &chosen).map_err(CliError::Paper)?,
        by: chosen.by,
    };
    if !survey.has_main_file() {
        return Ok(Assessment::Settled(Some(chosen)));
    }
    Ok(
        match paper::newer_tex(root, &listing, chosen.choice.path())? {
            Some(newer) => Assessment::Stale { chosen, newer },
            None => Assessment::Settled(Some(chosen)),
        },
    )
}

impl Assessment {
    /// The file to send with no question asked and no stop.
    pub fn unchecked(self) -> Option<Chosen> {
        match self {
            Assessment::Settled(chosen) => chosen,
            Assessment::Proposed(_) => None,
            Assessment::Stale { chosen, .. } => Some(chosen),
        }
    }
}

pub fn decide(
    root: &Path,
    toml: &Path,
    ui: &impl Ui,
    interactive: bool,
    assessment: Assessment,
    stale: (StalePdf, StaleFrom),
) -> Result<Option<Chosen>, CliError> {
    if !matches!(assessment, Assessment::Settled(_)) {
        ui.esc_cancels();
    }
    match assessment {
        Assessment::Settled(chosen) => Ok(chosen),
        Assessment::Proposed(Proposal { pdfs, tex }) if !interactive => {
            Err(CliError::PaperChoiceNeeded { pdfs, tex })
        }
        Assessment::Proposed(proposal) => {
            let choice = ask_which(ui, root, &proposal)?;
            valency_toml::set_paper(toml, &choice).map_err(|source| CliError::TomlWrite {
                path: toml.to_owned(),
                source,
            })?;
            let chosen = Chosen {
                choice,
                by: By::ValencyToml,
            };
            let newer = match &chosen.choice {
                Choice::Pdf(pdf) => newer_than_source(root, pdf)?,
                Choice::Tex(_) => None,
            };
            match newer {
                Some(newer) => when_stale(ui, interactive, chosen, &newer, stale),
                None => Ok(Some(chosen)),
            }
        }
        Assessment::Stale { chosen, newer } => when_stale(ui, interactive, chosen, &newer, stale),
    }
}

pub fn newer_than_source(root: &Path, pdf: &str) -> Result<Option<String>, CliError> {
    Ok(paper::newer_tex(root, &paper::list_uncapped(root)?, pdf)?)
}

pub fn ask_which(ui: &impl Ui, root: &Path, proposal: &Proposal) -> Result<Choice, CliError> {
    let help = question_help(proposal);
    let mut choices: Vec<Choice> = proposal.pdfs.iter().cloned().map(Choice::Pdf).collect();
    choices.extend(proposal.tex.clone().map(Choice::Tex));
    let mut options: Vec<String> = choices.iter().map(option).collect();
    options.push(ANOTHER_FILE.to_owned());
    let picked = ui.select("Which file is the paper?", &help, &options, 0)?;
    if picked == choices.len() {
        return ask_another(ui, root);
    }
    Ok(choices.swap_remove(picked))
}

pub fn question_help(proposal: &Proposal) -> String {
    match proposal.tex {
        Some(_) => format!("{WHY_PDF} valency.toml saves the choice as pdf or tex."),
        None => {
            "With no .tex files, Hub reads only a lone PDF. valency.toml saves the choice as pdf."
                .to_owned()
        }
    }
}

pub const ANOTHER_FILE: &str = "Another file…";

/// A path the researcher types, checked as `--pdf` or `--tex` would check it, until one passes.
pub fn ask_another(ui: &impl Ui, root: &Path) -> Result<Choice, CliError> {
    loop {
        let typed = ui.text(
            "Path to the paper, from the folder",
            "A PDF, sent alone, or a LaTeX main file (.tex), which sends the folder.",
            "",
            |typed| {
                if typed.trim().is_empty() {
                    Err("Type a path, or press Esc to stop.".to_owned())
                } else {
                    Ok(())
                }
            },
        )?;
        let typed = typed.trim().to_owned();
        let lower = typed.to_ascii_lowercase();
        let choice = if lower.ends_with(".pdf") {
            Choice::Pdf(typed)
        } else if lower.ends_with(".tex") {
            Choice::Tex(typed)
        } else {
            ui.say(&format!(
                "{typed}: give a .pdf or a .tex file, by its path in the folder."
            ));
            continue;
        };
        match paper::check_typed(root, choice)? {
            Ok(choice) => return Ok(choice),
            Err(err) => ui.say(&err.to_string()),
        }
    }
}

pub fn option(choice: &Choice) -> String {
    match choice {
        Choice::Tex(tex) => format!("{tex}: LaTeX, sending the folder"),
        Choice::Pdf(pdf) => format!("{pdf}: this PDF alone"),
    }
}

/// `a.pdf`, `a.pdf or b.pdf`, `a.pdf, b.pdf or c.pdf`.
pub fn either(pdfs: &[String]) -> String {
    match pdfs {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

pub fn setting_named(setting: StalePdf, from: StaleFrom) -> String {
    let key = setting.key();
    match from {
        StaleFrom::Default => format!("stale_pdf is {key} by default"),
        StaleFrom::Config => format!("stale_pdf = \"{key}\" in your valency config.toml"),
        StaleFrom::ValencyToml => format!("stale_pdf = \"{key}\" in valency.toml"),
        StaleFrom::Flag => format!("--stale-pdf {key}"),
    }
}

pub fn stale_message(pdf: &str, newer: &str, (setting, from): (StalePdf, StaleFrom)) -> String {
    let named = setting_named(setting, from);
    match setting {
        StalePdf::Ask => format!(
            "{pdf} is older than {newer}, so it may not match the LaTeX source. At a terminal, \
             submit would ask whether to send it anyway (selected), send the LaTeX source, or stop to rebuild it; without one (--yes, \
             --json, CI) it would stop before sending anything (pdf_stale); {named}."
        ),
        StalePdf::Stop => format!(
            "{pdf} is older than {newer}, so submit would stop before sending anything \
             (pdf_stale): {named}. Rebuild the PDF, or choose with --pdf or --tex."
        ),
        StalePdf::UseLatex => format!(
            "Would send the LaTeX source, not {pdf}: it is older than {newer}, so it may not \
             match the source ({named})."
        ),
        StalePdf::Allow => {
            format!("Would send {pdf} although it is older than {newer} ({named}).")
        }
    }
}

fn when_stale(
    ui: &impl Ui,
    interactive: bool,
    chosen: Chosen,
    newer: &str,
    (setting, from): (StalePdf, StaleFrom),
) -> Result<Option<Chosen>, CliError> {
    let pdf = chosen.choice.path().to_owned();
    let named = setting_named(setting, from);
    let send_pdf = match setting {
        StalePdf::Allow => true,
        StalePdf::UseLatex => false,
        StalePdf::Ask if interactive => {
            let options = [
                format!("Send {pdf} anyway"),
                "Send the LaTeX source, the folder, instead".to_owned(),
                "Stop to rebuild the PDF".to_owned(),
            ];
            let picked = ui.select(
                &format!("{pdf} is older than {newer}. Which should submit send?"),
                "The PDF may not match the LaTeX source.",
                &options,
                0,
            )?;
            if picked == 2 {
                ui.say(&format!(
                    "Stopped before anything was sent. Rebuild {pdf}, then run valency submit \
                     again."
                ));
                return Err(CliError::Prompt(crate::ui::PromptError::Cancelled));
            }
            return Ok((picked == 0).then_some(chosen));
        }
        StalePdf::Ask | StalePdf::Stop => {
            return Err(CliError::PdfStale {
                pdf,
                newer: newer.to_owned(),
            });
        }
    };
    if send_pdf {
        ui.say(&format!(
            "Sending {pdf} although it is older than {newer} ({named})."
        ));
        Ok(Some(chosen))
    } else {
        ui.say(&format!(
            "Sending the LaTeX source, not {pdf}: it is older than {newer}, so it may not match \
             the source ({named})."
        ));
        Ok(None)
    }
}

pub fn proposal_message(proposal: &Proposal) -> String {
    let Proposal { pdfs, tex } = proposal;
    let pdf = either(pdfs);
    let Some(tex) = tex else {
        return format!(
            "{pdf} could each be the paper, and with no .tex files Hub reads only a lone PDF. \
             With no pdf in valency.toml, submit at a terminal would ask which, and save the \
             answer; without one (--yes, --json, CI) it would stop before sending anything \
             (paper_choice_needed). To choose now, set pdf in valency.toml, or pass --pdf {}.",
            pdfs[0]
        );
    };
    format!(
        "{pdf} could be the paper in place of the LaTeX main file {tex}. {WHY_PDF} With no pdf or \
         tex in valency.toml, submit at a terminal would ask which file is the paper, PDF first, \
         and save the answer; without one (--yes, --json, CI) it would stop before sending \
         anything (paper_choice_needed). To choose now, set pdf or tex in valency.toml, or pass \
         --pdf {} or --tex {tex}.",
        pdfs[0]
    )
}
