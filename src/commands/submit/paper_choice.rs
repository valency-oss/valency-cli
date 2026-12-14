//! Which file `submit` sends when the folder holds a LaTeX main file and the PDF built from it:
//! the researcher confirms the PDF, and a PDF older than its source is sent only as `stale_pdf`
//! says.

use std::path::Path;

use crate::answers::{Answers, StalePdf};
use crate::cli::CliError;
use crate::paper::{self, By, Choice, Chosen, Matching, StaleFrom, Survey};
use crate::ui::Ui;
use crate::valency_toml;

pub const WHY_PDF: &str = "Hub reads PDFs more reliably than LaTeX source.";

/// The file to send, once the researcher has confirmed it where the folder needs that. `None`
/// sends the folder for Hub to find the paper in, as with no choice at all.
pub fn decide(
    root: &Path,
    toml: &Path,
    ui: &impl Ui,
    interactive: bool,
    flag: Option<Choice>,
    answers: &Answers,
    stale: (StalePdf, StaleFrom),
) -> Result<Option<Chosen>, CliError> {
    let chosen = match paper::chosen(flag, answers).map_err(CliError::Paper)? {
        // `--pdf` confirms the PDF for this run.
        Some(chosen) if chosen.by == By::Flag => return Ok(Some(chosen)),
        Some(chosen @ Chosen {
            choice: Choice::Tex(_),
            ..
        }) => return Ok(Some(chosen)),
        Some(chosen) => chosen,
        None => {
            let listing = paper::list_uncapped(root)?;
            let survey = Survey::of(root, &listing)?;
            let Some(matching) = paper::matching(root, &listing, &survey) else {
                return Ok(None);
            };
            if !interactive {
                return Err(CliError::PaperChoiceNeeded {
                    pdf: matching.pdf,
                    tex: matching.tex,
                });
            }
            let choice = ask_which(ui, &matching)?;
            valency_toml::set_paper(toml, &choice).map_err(|source| CliError::TomlWrite {
                path: toml.to_owned(),
                source,
            })?;
            let chosen = Chosen {
                choice,
                by: By::ValencyToml,
            };
            if let Choice::Tex(_) = chosen.choice {
                return Ok(Some(chosen));
            }
            chosen
        }
    };
    check_stale(root, ui, interactive, chosen, stale)
}

/// The prompt `init` and `submit` share: the PDF first and selected.
pub fn ask_which(ui: &impl Ui, matching: &Matching) -> Result<Choice, CliError> {
    let Matching { pdf, tex } = matching;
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

/// How the setting was given, for the line that says what it did.
pub fn setting_named(setting: StalePdf, from: StaleFrom) -> String {
    let key = setting.key();
    match from {
        StaleFrom::Default => format!("stale_pdf is {key} unless you set it"),
        StaleFrom::Config => format!("stale_pdf = \"{key}\" in your valency config.toml"),
        StaleFrom::ValencyToml => format!("stale_pdf = \"{key}\" in valency.toml"),
        StaleFrom::Flag => format!("--stale-pdf {key}"),
    }
}

/// A PDF chosen in valency.toml, or at the prompt, against the LaTeX source beside it. With no
/// LaTeX main file there is no source to send instead, so there's nothing to check.
fn check_stale(
    root: &Path,
    ui: &impl Ui,
    interactive: bool,
    chosen: Chosen,
    (setting, from): (StalePdf, StaleFrom),
) -> Result<Option<Chosen>, CliError> {
    let listing = paper::list_uncapped(root)?;
    let chosen = Chosen {
        choice: paper::check(root, &listing, &chosen).map_err(CliError::Paper)?,
        by: chosen.by,
    };
    if Survey::of(root, &listing)?.roots.is_empty() {
        return Ok(Some(chosen));
    }
    let pdf = chosen.choice.path().to_owned();
    let Some(newer) = paper::newer_tex(root, &listing, &pdf)? else {
        return Ok(Some(chosen));
    };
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
            picked == 0
        }
        StalePdf::Ask | StalePdf::Stop => {
            return Err(CliError::PdfStale { pdf, newer });
        }
    };
    if setting == StalePdf::Ask {
        return Ok(send_pdf.then_some(chosen));
    }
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
