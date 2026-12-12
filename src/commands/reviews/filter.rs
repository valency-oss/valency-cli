//! Which findings to show. Values within one flag are alternatives; flags narrow together. The
//! filter works on what Hub sent, so it never changes a review's state or its done mark.

use serde_json::{Value, json};

use super::ReviewError;
use crate::hub::{
    Finding, FindingKind, ReplyStance, ResponseStance, Review, ReviewId, ReviewResponse,
    ReviewSnapshot, Severity,
};

/// A severity level a flag can name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Level {
    Critical,
    Major,
    Minor,
    Trivial,
    Info,
}

impl Level {
    fn rank(self) -> u8 {
        match self {
            Level::Critical => 4,
            Level::Major => 3,
            Level::Minor => 2,
            Level::Trivial => 1,
            Level::Info => 0,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Level::Critical => "critical",
            Level::Major => "major",
            Level::Minor => "minor",
            Level::Trivial => "trivial",
            Level::Info => "info",
        }
    }
}

/// `--severity`: a level, or `none` for a finding without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SeverityFlag {
    Critical,
    Major,
    Minor,
    Trivial,
    Info,
    None,
}

impl SeverityFlag {
    fn level(self) -> Option<Level> {
        match self {
            SeverityFlag::Critical => Some(Level::Critical),
            SeverityFlag::Major => Some(Level::Major),
            SeverityFlag::Minor => Some(Level::Minor),
            SeverityFlag::Trivial => Some(Level::Trivial),
            SeverityFlag::Info => Some(Level::Info),
            SeverityFlag::None => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum KindFlag {
    Strength,
    Weakness,
    Question,
    Change,
    Comment,
}

impl KindFlag {
    fn kind(self) -> FindingKind {
        match self {
            KindFlag::Strength => FindingKind::Strength,
            KindFlag::Weakness => FindingKind::Weakness,
            KindFlag::Question => FindingKind::Question,
            KindFlag::Change => FindingKind::Change,
            KindFlag::Comment => FindingKind::Comment,
        }
    }
}

/// `--response-state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum StateFlag {
    /// Answerable, open for responses, seen by the author team, and with no response yet.
    NeedsResponse,
    /// No response yet, whatever its kind.
    Unanswered,
    /// At least one response.
    Responded,
    Addressed,
    WillAddress,
    Clarified,
    Disputed,
}

impl StateFlag {
    fn key(self) -> &'static str {
        match self {
            StateFlag::NeedsResponse => "needs_response",
            StateFlag::Unanswered => "unanswered",
            StateFlag::Responded => "responded",
            StateFlag::Addressed => "addressed",
            StateFlag::WillAddress => "will_address",
            StateFlag::Clarified => "clarified",
            StateFlag::Disputed => "disputed",
        }
    }
}

/// Where a finding's responses stand: its latest response's stance, or whether it needs one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseState {
    NeedsResponse,
    Unanswered,
    Replied(ReplyStance),
}

impl ResponseState {
    pub fn of(finding: &Finding, review: &Review, author_team: bool) -> ResponseState {
        match finding.latest_response() {
            Some(latest) => ResponseState::Replied(latest.stance),
            None if author_team && review.accepts_responses && finding.answerable => {
                ResponseState::NeedsResponse
            }
            None => ResponseState::Unanswered,
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ResponseState::NeedsResponse => "needs_response",
            ResponseState::Unanswered => "unanswered",
            ResponseState::Replied(stance) => stance.key(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
enum SeverityFilter {
    #[default]
    Any,
    /// Any of these levels, and with `none`, findings without one.
    OneOf {
        levels: Vec<Level>,
        none: bool,
    },
    AtLeast(Level),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FindingFilter {
    reviews: Vec<ReviewId>,
    findings: Vec<String>,
    kinds: Vec<FindingKind>,
    severity: SeverityFilter,
    states: Vec<StateFlag>,
}

/// The flags as clap read them.
#[derive(Debug, Clone, Default)]
pub struct FilterFlags {
    pub reviews: Vec<uuid::Uuid>,
    pub findings: Vec<String>,
    pub kinds: Vec<KindFlag>,
    pub severities: Vec<SeverityFlag>,
    pub min_severity: Option<Level>,
    pub states: Vec<StateFlag>,
    pub needs_response: bool,
}

impl FindingFilter {
    pub fn new(flags: &FilterFlags) -> FindingFilter {
        let severity = match (flags.min_severity, flags.severities.as_slice()) {
            (Some(level), _) => SeverityFilter::AtLeast(level),
            (None, []) => SeverityFilter::Any,
            (None, given) => SeverityFilter::OneOf {
                levels: given.iter().filter_map(|s| s.level()).collect(),
                none: given.contains(&SeverityFlag::None),
            },
        };
        let mut states = flags.states.clone();
        if flags.needs_response && !states.contains(&StateFlag::NeedsResponse) {
            states.push(StateFlag::NeedsResponse);
        }
        FindingFilter {
            reviews: dedup(flags.reviews.iter().map(|&r| ReviewId(r))),
            findings: dedup(flags.findings.iter().cloned()),
            kinds: dedup(flags.kinds.iter().map(|k| k.kind())),
            severity,
            states: dedup(states),
        }
    }

    pub fn findings(&self) -> &[String] {
        &self.findings
    }

    /// Only `--review`, or nothing: every finding of the chosen reviews stays.
    fn narrows_findings(&self) -> bool {
        !self.findings.is_empty()
            || !self.kinds.is_empty()
            || self.severity != SeverityFilter::Any
            || !self.states.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.reviews.is_empty() && !self.narrows_findings()
    }

    /// Every `--review` and `--finding` names something this snapshot shows.
    pub fn check(&self, reviews: &[Review]) -> Result<(), ReviewError> {
        let visible: Vec<ReviewId> = reviews.iter().map(|r| r.id).collect();
        if let Some(missing) = self.reviews.iter().find(|id| !visible.contains(id)) {
            return Err(ReviewError::SelectionInvalid {
                what: format!("This target shows no review {missing}"),
                visible: visible.iter().map(ToString::to_string).collect(),
            });
        }
        let chosen: Vec<&Review> = reviews
            .iter()
            .filter(|r| self.reviews.is_empty() || self.reviews.contains(&r.id))
            .collect();
        let ids: Vec<&str> = chosen
            .iter()
            .flat_map(|r| r.findings.iter().map(|f| f.id.as_str()))
            .collect();
        if let Some(missing) = self.findings.iter().find(|id| !ids.contains(&id.as_str())) {
            let mut visible: Vec<String> = ids.iter().map(|&id| id.to_owned()).collect();
            visible.dedup();
            return Err(ReviewError::SelectionInvalid {
                what: format!(
                    "No review shown has a finding {}",
                    super::render::line(missing)
                ),
                visible,
            });
        }
        Ok(())
    }

    fn matches(&self, finding: &Finding, state: ResponseState) -> bool {
        let id = self.findings.is_empty() || self.findings.iter().any(|f| f == finding.id.as_str());
        let kind = self.kinds.is_empty() || self.kinds.contains(&finding.kind);
        let severity = match &self.severity {
            SeverityFilter::Any => true,
            SeverityFilter::OneOf { levels, none } => match &finding.severity {
                None => *none,
                Some(severity) => levels.iter().any(|l| Some(l.rank()) == severity.rank()),
            },
            SeverityFilter::AtLeast(level) => finding
                .severity
                .as_ref()
                .and_then(Severity::rank)
                .is_some_and(|rank| rank >= level.rank()),
        };
        let response = self.states.is_empty()
            || self.states.iter().any(|flag| match flag {
                StateFlag::NeedsResponse => state == ResponseState::NeedsResponse,
                StateFlag::Unanswered => finding.responses.is_empty(),
                StateFlag::Responded => !finding.responses.is_empty(),
                StateFlag::Addressed => stance_is(state, ResponseStance::Addressed),
                StateFlag::WillAddress => stance_is(state, ResponseStance::WillAddress),
                StateFlag::Clarified => stance_is(state, ResponseStance::Clarified),
                StateFlag::Disputed => stance_is(state, ResponseStance::Disputed),
            });
        id && kind && severity && response
    }

    /// The filters as given, normalized, for `--json`'s `filters`.
    pub fn json(&self) -> Value {
        let (severity, min_severity) = match &self.severity {
            SeverityFilter::Any => (vec![], None),
            SeverityFilter::OneOf { levels, none } => {
                let mut keys: Vec<&str> = levels.iter().map(|l| l.key()).collect();
                if *none {
                    keys.push("none");
                }
                (keys, None)
            }
            SeverityFilter::AtLeast(level) => (vec![], Some(level.key())),
        };
        json!({
            "review": self.reviews.iter().map(ToString::to_string).collect::<Vec<_>>(),
            "finding": self.findings,
            "kind": self.kinds.iter().map(|k| k.key()).collect::<Vec<_>>(),
            "severity": severity,
            "min_severity": min_severity,
            "response_state": self.states.iter().map(|s| s.key()).collect::<Vec<_>>(),
        })
    }

    /// The reviews and findings this filter keeps, in display order within each review.
    pub fn apply<'a>(&self, snapshot: &'a ReviewSnapshot) -> View<'a> {
        let reviews = snapshot.reviews().unwrap_or_default();
        let team = snapshot.author_team;
        let mut counts = Counts {
            reviews_total: reviews.len(),
            ..Counts::default()
        };
        let mut shown = Vec::new();
        for review in reviews {
            let all: Vec<FindingView<'a>> = review
                .findings
                .iter()
                .map(|finding| FindingView {
                    finding,
                    state: ResponseState::of(finding, review, team),
                })
                .collect();
            counts.findings_total += all.len();
            counts.needs_response += all
                .iter()
                .filter(|f| f.state == ResponseState::NeedsResponse)
                .count();
            if !self.reviews.is_empty() && !self.reviews.contains(&review.id) {
                continue;
            }
            let findings: Vec<FindingView<'a>> = all
                .into_iter()
                .filter(|f| self.matches(f.finding, f.state))
                .collect();
            counts.findings_shown += findings.len();
            let unmatched: &'a [ReviewResponse] = if self.narrows_findings() {
                &[]
            } else {
                &review.unmatched_responses
            };
            shown.push(ReviewView {
                review,
                findings,
                unmatched,
            });
        }
        counts.reviews_shown = shown.len();
        View {
            reviews: shown,
            counts,
        }
    }
}

fn stance_is(state: ResponseState, stance: ResponseStance) -> bool {
    state == ResponseState::Replied(ReplyStance::Known(stance))
}

fn dedup<T: PartialEq>(items: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut out = Vec::new();
    for item in items {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub reviews_total: usize,
    pub reviews_shown: usize,
    pub findings_total: usize,
    pub findings_shown: usize,
    /// Across every visible review, whatever the filters.
    pub needs_response: usize,
}

impl Counts {
    pub fn json(self) -> Value {
        json!({
            "reviews_total": self.reviews_total,
            "reviews_shown": self.reviews_shown,
            "findings_total": self.findings_total,
            "findings_shown": self.findings_shown,
            "needs_response": self.needs_response,
        })
    }
}

#[derive(Debug)]
pub struct View<'a> {
    pub reviews: Vec<ReviewView<'a>>,
    pub counts: Counts,
}

#[derive(Debug)]
pub struct ReviewView<'a> {
    pub review: &'a Review,
    pub findings: Vec<FindingView<'a>>,
    pub unmatched: &'a [ReviewResponse],
}

#[derive(Debug, Clone, Copy)]
pub struct FindingView<'a> {
    pub finding: &'a Finding,
    pub state: ResponseState,
}

/// Hub web's order of kinds, then any kind this CLI doesn't know.
pub const KIND_ORDER: [(FindingKind, &str); 6] = [
    (FindingKind::Strength, "Strengths"),
    (FindingKind::Weakness, "Weaknesses"),
    (FindingKind::Question, "Questions"),
    (FindingKind::Change, "Requested changes"),
    (FindingKind::Comment, "Comments"),
    (FindingKind::Unknown, "Other findings"),
];

/// Within one kind: critical first, down to info, then no severity and unknown ones, each in
/// the review's own order.
pub fn by_severity<'a>(findings: &[FindingView<'a>], kind: FindingKind) -> Vec<FindingView<'a>> {
    let mut of_kind: Vec<FindingView<'a>> = findings
        .iter()
        .filter(|f| f.finding.kind == kind)
        .copied()
        .collect();
    of_kind.sort_by_key(|f| {
        std::cmp::Reverse(
            f.finding
                .severity
                .as_ref()
                .and_then(Severity::rank)
                .map_or(0, |rank| u16::from(rank) + 1),
        )
    });
    of_kind
}
