use std::io::IsTerminal;

use console::Style;

use super::filter::{self, FindingFilter, FindingView, ResponseState, View};
use crate::hub::{
    Evidence, Finding, ReplyStance, RequestedReview, ResponseStance, Review, ReviewLifecycle,
    ReviewResponse, ReviewSnapshot, ReviewTarget, Severity,
};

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
            ResponseState::NeedsResponse => ("NEEDS RESPONSE".to_owned(), Style::new().bold()),
            ResponseState::Unanswered => return None,
            ResponseState::Replied(stance) => (
                stance.label().to_uppercase(),
                match stance {
                    ReplyStance::Known(ResponseStance::Addressed) => Style::new().green(),
                    ReplyStance::Known(ResponseStance::WillAddress) => Style::new().blue(),
                    ReplyStance::Known(ResponseStance::Disputed) => Style::new().yellow(),
                    ReplyStance::Known(ResponseStance::Clarified) | ReplyStance::Unknown => {
                        Style::new()
                    }
                },
            ),
        };
        Some(self.style(style).apply_to(word).to_string())
    }
}

fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{061C}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}'
    )
}

pub fn line(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() || hidden(c) { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn block(text: &str) -> String {
    text.chars()
        .filter(|&c| c == '\n' || c == '\t' || !(c.is_control() || hidden(c)))
        .collect()
}

pub fn when(at: jiff::Timestamp) -> String {
    at.strftime("%Y-%m-%d %H:%M UTC").to_string()
}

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

pub fn requested(page: &Page, requested: &RequestedReview, message: &str) -> Vec<String> {
    let mut out = Vec::new();
    let heading = match requested.target {
        ReviewTarget::Upload(_) => "Upload",
        ReviewTarget::Version { .. } => "Version",
    };
    out.push(format!(
        "{} · {}",
        page.strong(heading),
        requested.lifecycle.key()
    ));
    out.push(match requested.target {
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
    if let Some(req) = &requested.request {
        out.push(format!(
            "Request {} ({})",
            page.id(&req.id.to_string()),
            req.stage.key()
        ));
    }
    if let Some(url) = &requested.review_url {
        out.push(format!("On Hub: {}", line(url)));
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

const ID_COLUMN_MAX: usize = 24;

fn id_column(findings: &[FindingView<'_>]) -> usize {
    findings
        .iter()
        .map(|f| console::measure_text_width(&line(f.finding.id.as_str())))
        .max()
        .unwrap_or(0)
        .min(ID_COLUMN_MAX)
}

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
    let mut ids = format!(
        "{pad}{} {}",
        page.muted("Response"),
        page.id(&response.id.to_string())
    );
    if let Some(revision) = &response.revision {
        ids += &page.muted(&format!(" · revision {}", revision.as_str()));
    }
    out.push(ids);
    wrap(out, &response.body, indent + 2, page.width);
}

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

pub fn one_finding(page: &Page, view: &FindingView<'_>) -> Vec<String> {
    let kind = filter::KIND_ORDER
        .iter()
        .find(|(kind, _)| *kind == view.finding.kind)
        .map_or("Finding", |(_, heading)| heading);
    let mut out = vec![page.strong(kind), badge_line(page, view, 0, true)];
    finding_detail(page, &mut out, view.finding);
    out
}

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
    let filtered = counts.findings_shown < counts.findings_total
        || counts.reviews_shown < counts.reviews_total;
    if filtered && counts.needs_response > 0 {
        match counts.needs_response_shown {
            1 => {
                summary += &format!(
                    " 1 shown needs a response ({} overall).",
                    counts.needs_response
                )
            }
            n => {
                summary += &format!(
                    " {n} shown need a response ({} overall).",
                    counts.needs_response
                )
            }
        }
    } else {
        match counts.needs_response {
            0 => {}
            1 => summary += " 1 needs a response.",
            n => summary += &format!(" {n} need a response."),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_page_wraps_prose_and_keeps_code_math_and_indented_lines_verbatim() {
        let fence = "let total: u64 = values.iter().map(|v| v * v).sum();";
        let math = r"\mathbb{E}[X] = \sum_{i=1}^{n} p_i x_i \le \sqrt{\operatorname{Var}(X)}";
        let indented = "    indented_line_that_is_longer_than_forty_columns_wide()";
        let text = format!(
            "This paragraph is long enough that a forty column page has to break it across \
             several lines without losing a word.\n\n```rust\n{fence}\n```\n$$\n{math}\n$$\n\
             {indented}\nShort closing prose."
        );
        let mut out = Vec::new();
        wrap(&mut out, &text, 6, 40);

        let verbatim = ["```rust", fence, "```", "$$", math, "$$", indented];
        for raw in verbatim {
            assert!(
                out.contains(&format!("      {raw}")),
                "{raw:?} passes through in {out:#?}"
            );
        }
        let prose: Vec<&String> = out
            .iter()
            .filter(|l| !l.is_empty() && !verbatim.iter().any(|raw| l.ends_with(raw)))
            .collect();
        assert!(prose.len() > 3, "the paragraph wraps: {out:#?}");
        for l in &prose {
            assert!(console::measure_text_width(l) <= 40, "{l:?} fits in 40");
            assert!(l.starts_with("      "), "{l:?} keeps the indent");
        }
        let words: Vec<&str> = prose.iter().flat_map(|l| l.split_whitespace()).collect();
        assert_eq!(
            words.join(" "),
            "This paragraph is long enough that a forty column page has to break it across \
             several lines without losing a word. Short closing prose."
        );
    }
}
