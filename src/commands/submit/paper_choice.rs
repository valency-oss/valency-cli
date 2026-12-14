use std::path::Path;

use crate::answers::{Answers, StalePdf};
use crate::cli::CliError;
use crate::paper::{self, BuiltPdf, By, Choice, Chosen, StaleFrom, Survey};
use crate::ui::Ui;
use crate::valency_toml;

pub const WHY_PDF: &str = "Hub reads PDFs more reliably than LaTeX source.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Assessment {
    Settled(Option<Chosen>),
    Proposed {
        matching: BuiltPdf,
        newer: Option<String>,
    },
    Stale {
        chosen: Chosen,
        newer: String,
    },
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
        return Ok(match paper::built_pdf(root, &listing, &survey) {
            Some(matching) => Assessment::Proposed {
                newer: paper::newer_tex(root, &listing, &matching.pdf)?,
                matching,
            },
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

pub fn decide(
    root: &Path,
    toml: &Path,
    ui: &impl Ui,
    interactive: bool,
    flag: Option<Choice>,
    answers: &Answers,
    stale: (StalePdf, StaleFrom),
) -> Result<Option<Chosen>, CliError> {
    let assessment = assess(root, flag, answers)?;
    if !matches!(assessment, Assessment::Settled(_)) {
        ui.esc_cancels();
    }
    match assessment {
        Assessment::Settled(chosen) => Ok(chosen),
        Assessment::Proposed { matching, .. } if !interactive => Err(CliError::PaperChoiceNeeded {
            pdf: matching.pdf,
            tex: matching.tex,
        }),
        Assessment::Proposed { matching, newer } => {
            let choice = ask_which(ui, &matching)?;
            valency_toml::set_paper(toml, &choice).map_err(|source| CliError::TomlWrite {
                path: toml.to_owned(),
                source,
            })?;
            let chosen = Chosen {
                choice,
                by: By::ValencyToml,
            };
            match (&chosen.choice, newer) {
                (Choice::Pdf(_), Some(newer)) => when_stale(ui, interactive, chosen, &newer, stale),
                _ => Ok(Some(chosen)),
            }
        }
        Assessment::Stale { chosen, newer } => when_stale(ui, interactive, chosen, &newer, stale),
    }
}

pub fn ask_which(ui: &impl Ui, matching: &BuiltPdf) -> Result<Choice, CliError> {
    let BuiltPdf { pdf, tex } = matching;
    let help = format!(
        "{pdf} is the PDF built from {tex}. {WHY_PDF} valency.toml saves the choice as pdf or tex."
    );
    let options = [
        format!("{pdf}: the PDF built from {tex}"),
        format!("{tex}: LaTeX, sending the folder"),
    ];
    let picked = ui.select("Which file is the paper?", &help, &options, 0)?;
    Ok(if picked == 0 {
        Choice::Pdf(pdf.clone())
    } else {
        Choice::Tex(tex.clone())
    })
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
             submit would ask whether to send it anyway or the LaTeX source; without one (--yes, \
             --json, CI) it would stop before sending anything (pdf_stale); {named}."
        ),
        StalePdf::Stop => format!(
            "{pdf} is older than {newer}, so submit would stop before sending anything \
             (pdf_stale): {named}. Rebuild the PDF, or choose with --pdf or --tex."
        ),
        StalePdf::Latex => format!(
            "Would send the LaTeX source, not {pdf}: it is older than {newer}, so it may not \
             match the source ({named})."
        ),
        StalePdf::Pdf => {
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
        StalePdf::Pdf => true,
        StalePdf::Latex => false,
        StalePdf::Ask if interactive => {
            let options = [
                format!("Send {pdf} anyway"),
                "Send the LaTeX source, the folder, instead".to_owned(),
            ];
            let picked = ui.select(
                &format!("{pdf} is older than {newer}. Which should submit send?"),
                "The PDF may not match the source. To send it up to date, stop here (Esc), \
                 rebuild it, and run submit again.",
                &options,
                1,
            )?;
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

pub fn proposal_message(matching: &BuiltPdf) -> String {
    let BuiltPdf { pdf, tex } = matching;
    format!(
        "{pdf} is the PDF built from {tex}. {WHY_PDF} With no pdf or tex in valency.toml, \
         submit at a terminal would ask which file is the paper, with {pdf} first, and save the \
         answer; without one (--yes, --json, CI) it would stop before sending anything \
         (paper_choice_needed). To choose now, set pdf or tex in valency.toml, or pass --pdf \
         {pdf} or --tex {tex}."
    )
}
