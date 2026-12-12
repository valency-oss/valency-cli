//! Reviews as people read them, on stdout. Styling only when stdout is a terminal that takes
//! it; every badge is a word too, so nothing depends on colour. Hub's text is cleaned of
//! terminal controls here and only here: `--json` keeps it as Hub sent it.

use std::io::IsTerminal;

use console::Style;

use crate::hub::{ReviewLifecycle, ReviewSnapshot, ReviewTarget};

/// How to print: styled or not.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub colors: bool,
}

impl Page {
    pub fn stdout() -> Page {
        let terminal =
            std::io::stdout().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb");
        Page {
            colors: terminal && std::env::var_os("NO_COLOR").is_none() && console::colors_enabled(),
        }
    }

    fn style(&self, style: Style) -> Style {
        style.for_stdout().force_styling(self.colors)
    }

    fn strong(&self, text: &str) -> String {
        self.style(Style::new().bold()).apply_to(text).to_string()
    }

    fn id(&self, text: &str) -> String {
        self.style(Style::new().cyan()).apply_to(text).to_string()
    }
}

fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Hub's text for one line: no control, escape or bidi characters, whitespace collapsed. Every
/// string Hub or a reviewer chose goes through this before a terminal sees it.
pub fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() || hidden(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn when(at: jiff::Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

/// The title, what the target is, and where its responses stand.
pub fn header(page: &Page, snapshot: &ReviewSnapshot, message: &str) -> Vec<String> {
    let mut out = Vec::new();
    let title = snapshot.title.as_deref().map_or_else(
        || match snapshot.target {
            ReviewTarget::Upload(_) => "Upload".to_owned(),
            ReviewTarget::Version { .. } => "Untitled".to_owned(),
        },
        line,
    );
    out.push(format!(
        "{} · {}",
        page.strong(&title),
        snapshot.lifecycle.key()
    ));
    out.push(match snapshot.target {
        ReviewTarget::Upload(submission) => format!("Submission {submission}"),
        ReviewTarget::Version {
            work,
            version,
            number,
        } => match number {
            Some(n) => format!("Version {version} (version {n} of work {work})"),
            None => format!("Version {version} (work {work})"),
        },
    });
    out.push(message.to_owned());
    if matches!(
        snapshot.lifecycle,
        ReviewLifecycle::Published | ReviewLifecycle::Retracted | ReviewLifecycle::Replaced
    ) {
        out.push("Read-only: this version no longer takes responses.".into());
    } else if snapshot.author_team && !snapshot.review_ids().is_empty() {
        match &snapshot.responses_done {
            Some(done) if done.covers_latest => out.push(format!(
                "Responses acknowledged by {} on {}.",
                line(&done.done_by),
                when(done.done_at)
            )),
            Some(_) => out.push(
                "A newer review needs acknowledgment: read it, then run valency reviews done."
                    .into(),
            ),
            None if snapshot.responses_pending => {
                out.push("Responses still need acknowledgment before Publish/DOI.".into())
            }
            None => {}
        }
    }
    if let Some(url) = &snapshot.review_url {
        out.push(format!("On Hub: {}", line(url)));
    }
    out
}

/// `reviews status`: the header, then each review's id.
pub fn status(page: &Page, snapshot: &ReviewSnapshot, message: &str) -> Vec<String> {
    let mut out = header(page, snapshot, message);
    let ids = snapshot.review_ids();
    if !ids.is_empty() {
        out.push(String::new());
        let noun = if ids.len() == 1 { "review" } else { "reviews" };
        out.push(format!("{} {noun}:", ids.len()));
        out.extend(
            ids.iter()
                .map(|id| format!("  {}", page.id(&id.to_string()))),
        );
    }
    out
}
