//! Reviews as people read them, on stdout. Styling only when stdout is a terminal that takes
//! it; every badge is a word too, so nothing depends on colour. Hub's text is cleaned of
//! terminal controls here and only here: `--json` keeps it as Hub sent it.

use std::io::IsTerminal;

use console::Style;

use super::filter::{self, FindingFilter, FindingView, ResponseState, View};
use crate::hub::{
    Evidence, Finding, ReplyStance, Review, ReviewLifecycle, ReviewResponse, ReviewSnapshot,
    ReviewTarget, Severity,
};

/// How to print: styled or not, and how wide.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub colors: bool,
    pub width: usize,
}

impl Page {
    pub fn stdout() -> Page {
        let terminal =
            std::io::stdout().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb");
        let width = if terminal {
            usize::from(console::Term::stdout().size().1).clamp(40, 100)
        } else {
            80
        };
        Page {
            colors: terminal && std::env::var_os("NO_COLOR").is_none() && console::colors_enabled(),
            width,
        }
    }

    #[cfg(test)]
    pub fn plain() -> Page {
        Page {
            colors: false,
            width: 80,
        }
    }

    fn style(&self, style: Style) -> Style {
        style.for_stdout().force_styling(self.colors)
    }

    fn strong(&self, text: &str) -> String {
        self.style(Style::new().bold()).apply_to(text).to_string()
    }

    fn muted(&self, text: &str) -> String {
        self.style(Style::new().dim()).apply_to(text).to_string()
    }

    fn id(&self, text: &str) -> String {
        self.style(Style::new().cyan()).apply_to(text).to_string()
    }

    fn severity(&self, severity: &Severity) -> String {
        let word = format!("[{}]", line(severity.key()).to_uppercase());
        let style = match severity {
            Severity::Critical => Style::new().red().bold(),
            Severity::Major => Style::new().yellow(),
            Severity::Minor => Style::new().blue(),
            _ => Style::new().dim(),
        };
        self.style(style).apply_to(word).to_string()
    }

    fn state(&self, state: ResponseState) -> Option<String> {
        let (word, style) = match state {
            ResponseState::NeedsResponse => ("NEEDS RESPONSE", Style::new().bold()),
            ResponseState::Unanswered => return None,
            ResponseState::Replied(stance) => (
                stance_word(stance),
                match stance.key() {
                    "addressed" => Style::new().green(),
                    "will_address" => Style::new().blue(),
                    "disputed" => Style::new().yellow(),
                    _ => Style::new(),
                },
            ),
        };
        Some(self.style(style).apply_to(word).to_string())
    }
}

fn stance_word(stance: ReplyStance) -> &'static str {
    match stance.key() {
        "addressed" => "ADDRESSED",
        "will_address" => "WILL ADDRESS",
        "clarified" => "CLARIFIED",
        "disputed" => "DISPUTED",
        _ => "RESPONDED",
    }
}

fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

/// Hub's text for one line: no control, escape or bidi characters, whitespace collapsed. Every
/// string Hub or a reviewer chose goes through this, or `block`, before a terminal sees it.
pub fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() || hidden(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Hub's text as a block: line breaks and tabs stay; other controls, escapes and bidi
/// characters go.
pub fn block(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !(c.is_control() || hidden(c)))
        .collect()
}

fn when(at: jiff::Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

/// Lines of `text`, wrapped at words to fit after `indent` spaces. Fenced code and display
/// math stay as written.
fn wrap(out: &mut Vec<String>, text: &str, indent: usize, width: usize) {
    let pad = " ".repeat(indent);
    let room = width.saturating_sub(indent).max(20);
    let mut fenced = false;
    for raw in block(text).lines() {
        let trimmed = raw.trim_start();
        if trimmed.starts_with("```") || trimmed == "$$" {
            fenced = !fenced;
            out.push(format!("{pad}{raw}"));
            continue;
        }
        if fenced || raw.starts_with("    ") || raw.starts_with('\t') {
            out.push(format!("{pad}{raw}"));
            continue;
        }
        if raw.trim().is_empty() {
            out.push(String::new());
            continue;
        }
        let lead = &raw[..raw.len() - trimmed.len()];
        let mut current = String::new();
        for word in trimmed.split_whitespace() {
            if !current.is_empty()
                && console::measure_text_width(&current) + 1 + console::measure_text_width(word)
                    > room.saturating_sub(lead.len())
            {
                out.push(format!("{pad}{lead}{current}"));
                current.clear();
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
        out.push(format!("{pad}{lead}{current}"));
    }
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

fn referees(review: &Review) -> String {
    let named: Vec<String> = review
        .referees
        .iter()
        .map(|r| {
            let system = [r.system.as_deref(), r.system_version.as_deref()]
                .into_iter()
                .flatten()
                .map(line)
                .collect::<Vec<_>>()
                .join(" ");
            let kind = match r.referee_type.as_str() {
                "ai" => "AI referee".to_owned(),
                "human" => "Referee".to_owned(),
                other => line(other),
            };
            if system.is_empty() {
                kind
            } else {
                format!("{kind} {system}")
            }
        })
        .collect();
    if named.is_empty() {
        "Review".into()
    } else {
        named.join(", ")
    }
}

fn review_header(page: &Page, out: &mut Vec<String>, review: &Review, full: bool) {
    out.push(format!(
        "{} {} · {} · received {}",
        page.strong("Review"),
        page.id(&review.id.to_string()),
        referees(review),
        when(review.received_at)
    ));
    if let Some(opinion) = &review.opinion {
        let verdict: Vec<String> = [
            opinion.recommendation.as_deref(),
            opinion.stance.as_deref(),
            opinion.revision_requirement.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(line)
        .collect();
        if !verdict.is_empty() {
            out.push(format!("  Opinion: {}", verdict.join(" · ")));
        }
        if let Some(summary) = &opinion.opinion_summary {
            wrap(out, summary, 2, page.width);
        }
        if full && let Some(rationale) = &opinion.rationale {
            wrap(out, &format!("Rationale: {rationale}"), 2, page.width);
        }
    }
    if let Some(summary) = &review.work_summary {
        wrap(out, &format!("Summary: {summary}"), 2, page.width);
    }
    for claim in &review.work_summary_claims {
        wrap(out, &format!("Claim: {claim}"), 2, page.width);
    }
    if !review.accepts_responses {
        out.push("  This review takes no responses.".into());
    }
}

/// The widest a finding id pads its column to; a longer id overflows its own row only.
const ID_COLUMN_MAX: usize = 24;

/// The id column's width: the widest id shown, up to `ID_COLUMN_MAX`.
fn id_column(findings: &[FindingView<'_>]) -> usize {
    findings
        .iter()
        .map(|f| console::measure_text_width(&line(f.finding.id.as_str())))
        .max()
        .unwrap_or(0)
        .min(ID_COLUMN_MAX)
}

/// The finding's one line. `expanded` leaves out an untitled finding's snippet, since its whole
/// text follows.
fn badge_line(page: &Page, view: &FindingView<'_>, id_width: usize, expanded: bool) -> String {
    let finding = view.finding;
    let id = line(finding.id.as_str());
    let mut parts = vec![format!(
        "{}{}",
        page.id(&id),
        " ".repeat(id_width.saturating_sub(console::measure_text_width(&id)))
    )];
    if let Some(severity) = &finding.severity {
        parts.push(page.severity(severity));
    }
    if let Some(state) = page.state(view.state) {
        parts.push(state);
    }
    match &finding.title {
        Some(title) => parts.push(line(title)),
        None if expanded => {}
        None => {
            let first = line(finding.text.lines().next().unwrap_or(""));
            parts.push(console::truncate_str(&first, 72, "…").into_owned());
        }
    }
    format!("  {}", parts.join("  "))
}

fn location(e: &Evidence) -> String {
    let mut parts = Vec::new();
    if let Some(page) = e.page {
        parts.push(format!("p. {page}"));
    }
    if let Some(section) = &e.section {
        parts.push(format!("§ {}", line(section)));
    }
    for (name, value) in [
        ("", &e.label),
        ("Figure ", &e.figure),
        ("Table ", &e.table),
        ("Eq. ", &e.equation),
    ] {
        if let Some(value) = value {
            parts.push(format!("{name}{}", line(value)));
        }
    }
    parts.join(" · ")
}

fn response_lines(page: &Page, out: &mut Vec<String>, response: &ReviewResponse, indent: usize) {
    let pad = " ".repeat(indent);
    let author = response
        .author_name
        .as_deref()
        .map_or_else(|| "Author".to_owned(), line);
    let edited = if response.updated_at.is_some() {
        " (edited)"
    } else {
        ""
    };
    out.push(format!(
        "{pad}{author} · {} · {}{edited}",
        response.stance.label(),
        when(response.created_at)
    ));
    let mut ids = format!("{pad}Response {}", page.id(&response.id.to_string()));
    if let Some(revision) = &response.revision {
        ids += &format!(" · revision {}", revision.as_str());
    }
    out.push(page.muted(&ids));
    wrap(out, &response.body, indent + 2, page.width);
}

/// Everything about a finding below its line, starting with its whole text.
fn finding_detail(page: &Page, out: &mut Vec<String>, finding: &Finding) {
    wrap(out, &finding.text, 6, page.width);
    let mut facts = Vec::new();
    if !finding.tags.is_empty() {
        facts.push(format!(
            "Tags: {}",
            finding
                .tags
                .iter()
                .map(|t| line(t))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(p) = finding.probability {
        facts.push(format!("Probability {p:.2}"));
    }
    if !facts.is_empty() {
        out.push(format!("      {}", facts.join(" · ")));
    }
    if !finding.addresses.is_empty() {
        out.push(format!(
            "      Addresses {}",
            finding
                .addresses
                .iter()
                .map(|a| line(a))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    for e in &finding.evidence {
        let at = location(e);
        out.push(if at.is_empty() {
            "      Evidence".into()
        } else {
            format!("      Evidence · {at}")
        });
        let quote = e.quote.as_ref().or(e.text_anchor.as_ref());
        if let Some(quote) = quote {
            let mut quoted = Vec::new();
            wrap(&mut quoted, quote, 0, page.width.saturating_sub(10));
            out.extend(quoted.into_iter().map(|q| format!("        > {q}")));
        }
        if let Some(anchor) = e.text_anchor.as_ref().filter(|a| Some(*a) != quote) {
            wrap(out, &format!("Anchor: {anchor}"), 8, page.width);
        }
    }
    for edit in &finding.suggested_edits {
        out.push("      Suggested edit".into());
        if let Some(original) = &edit.original {
            for l in block(original).lines() {
                out.push(format!("        - {l}"));
            }
        }
        for l in block(&edit.replacement).lines() {
            out.push(format!("        + {l}"));
        }
    }
    if finding.responses.is_empty() {
        return;
    }
    out.push("      Responses".into());
    let mut responses: Vec<&ReviewResponse> = finding.responses.iter().collect();
    responses.sort_by_key(|r| (r.created_at, r.id));
    for response in responses {
        response_lines(page, out, response, 8);
    }
}

/// One finding in full, with its kind, as `reviews respond` shows it before asking.
pub fn one_finding(page: &Page, view: &FindingView<'_>) -> Vec<String> {
    let kind = filter::KIND_ORDER
        .iter()
        .find(|(kind, _)| *kind == view.finding.kind)
        .map_or("Finding", |(_, heading)| heading);
    let mut out = vec![page.strong(kind), badge_line(page, view, 0, true)];
    finding_detail(page, &mut out, view.finding);
    out
}

/// `reviews show`: the header, then each review and its findings, grouped by kind.
pub fn show(
    page: &Page,
    snapshot: &ReviewSnapshot,
    view: &View<'_>,
    filter: &FindingFilter,
    full: bool,
    message: &str,
) -> Vec<String> {
    let mut out = header(page, snapshot, message);
    let counts = view.counts;
    if counts.reviews_total == 0 {
        out.push(String::new());
        out.push("No reviews yet.".into());
        return out;
    }
    let reviews = if counts.reviews_total == 1 {
        "1 review".to_owned()
    } else {
        format!("{} reviews", counts.reviews_total)
    };
    let mut summary = format!(
        "Showing {} of {} findings from {reviews}.",
        counts.findings_shown, counts.findings_total
    );
    if counts.needs_response > 0 {
        summary += &format!(" {} need a response.", counts.needs_response);
    }
    out.push(summary);
    let expand = |f: &FindingView<'_>| {
        full || filter
            .findings()
            .iter()
            .any(|id| id == f.finding.id.as_str())
    };
    for review in &view.reviews {
        out.push(String::new());
        review_header(page, &mut out, review.review, full);
        let id_width = id_column(&review.findings);
        for (kind, heading) in filter::KIND_ORDER {
            let findings = filter::by_severity(&review.findings, kind);
            if findings.is_empty() {
                continue;
            }
            if out.last().is_some_and(|l| !l.is_empty()) {
                out.push(String::new());
            }
            out.push(page.strong(heading));
            for f in &findings {
                out.push(badge_line(page, f, id_width, expand(f)));
                if expand(f) {
                    finding_detail(page, &mut out, f.finding);
                    out.push(String::new());
                }
            }
        }
        if !review.unmatched.is_empty() {
            out.push(String::new());
            out.push(page.strong("Responses to findings this review no longer has"));
            for response in review.unmatched {
                response_lines(page, &mut out, response, 2);
            }
        }
    }
    if counts.findings_shown == 0 && !filter.is_empty() {
        out.push(String::new());
        out.push(format!(
            "0 of {} findings match these filters.",
            counts.findings_total
        ));
    } else if !full && counts.findings_shown > 0 && filter.findings().is_empty() {
        out.push(String::new());
        out.push(
            page.muted("Show a finding in full with --finding ID, or every finding with --full."),
        );
    }
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}
