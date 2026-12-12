use std::fmt;
use std::time::Duration;

use serde_json::{Value, json};

use super::wire;
use super::{SubmissionId, SubmissionState, WorkId};

use crate::next::{self, Next};

#[derive(Debug, Clone)]
pub enum HubError {
    /// Hub refused the request with its error envelope.
    Api(Box<ApiError>),
    /// 401: Hub didn't accept `VALENCY_TOKEN`.
    Unauthorized(Box<ApiError>),
    /// 426: Hub no longer serves this version of the CLI.
    UpgradeRequired(Box<ApiError>),
    RateLimited {
        retry_after: Option<Duration>,
    },
    /// No answer from Hub: DNS, TLS, a refused connection or a timeout.
    Network(String),
    /// Hub's TLS certificate can't be checked: the system has no CA certificates, or none that
    /// issued it, as behind a proxy that inspects TLS. Waiting won't help.
    Untrusted(String),
    /// An answer this CLI can't read, such as a proxy's HTML page.
    Unexpected {
        status: u16,
        detail: String,
        /// `Retry-After` on a 502, 503 or 504, whatever the body.
        retry_after: Option<Duration>,
    },
    Unsendable(Vec<FieldError>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApiError {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub errors: Vec<FieldError>,
    /// `archive_unsafe`: the files Hub refused, and why, such as `duplicate_path`.
    pub paths: Vec<String>,
    pub reason: Option<String>,
    /// The submission's state, on 409 `wrong_status`.
    pub submission_status: Option<SubmissionState>,
    /// On 409 `duplicate_file`, and on `finalize_refused` for `integrity_response_required` when
    /// Hub names the work its question is about.
    pub duplicate: Option<DuplicateMatch>,
    /// On `finalize_refused` for `integrity_response_required`, from a Hub whose review page saves
    /// an answer without finalizing. An older Hub leaves it out.
    pub notice_status: Option<NoticeStatus>,
    /// With `notice_status`, when the submission's own question is in the way: the question to
    /// answer, from a Hub that takes answers from the CLI.
    pub question: Option<Question>,
    pub min_version: Option<String>,
    /// `submission_cap_reached`: how many submissions Hub allows in 24 hours, and how long until
    /// it takes this account's next one, from `Retry-After`.
    pub cap: Option<i64>,
    pub retry_after: Option<Duration>,
    pub next_review_at: Option<jiff::Timestamp>,
    /// `review_target_moved`: the version an upload became, when the caller may read it.
    pub work_version_id: Option<super::WorkVersionId>,
    /// `review_finding_not_found`: the finding id the review doesn't have.
    pub review_finding_id: Option<String>,
    pub body: Value,
    /// `token_permission`: VALENCY_TOKEN's hint, so the researcher can find it in Hub.
    pub token_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldError {
    /// In `valency.toml`'s terms, such as `authors[1].email`.
    pub path: String,
    pub code: String,
    pub message: String,
}

impl FieldError {
    /// Only the researcher has a co-author's email: an agent would have to invent one.
    fn is_missing_coauthor_email(&self) -> bool {
        self.code == "missing"
            && self
                .path
                .strip_prefix("authors[")
                .and_then(|rest| rest.strip_suffix("].email"))
                .is_some_and(|i| !i.is_empty() && i.bytes().all(|b| b.is_ascii_digit()))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct DuplicateMatch {
    pub relationship: MatchRelationship,
    pub submission: Option<(SubmissionId, SubmissionState)>,
    pub work: Option<(WorkId, String)>,
    /// The matched work's version; none for an unpublished draft.
    pub work_version: Option<i64>,
    /// Where the researcher opens the matched work, when Hub gives one.
    pub work_url: Option<String>,
}

/// The question a refusal names, and the answers it takes that this CLI knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub finding: uuid::Uuid,
    /// Each answer, and whether it needs a note.
    pub allowed: Vec<(super::QuestionAnswer, bool)>,
}

impl Question {
    pub fn takes(&self, answer: super::QuestionAnswer) -> Option<bool> {
        self.allowed
            .iter()
            .find(|(allowed, _)| *allowed == answer)
            .map(|(_, note)| *note)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeStatus {
    /// The question has no answer yet.
    Unanswered,
    /// The answer asked Valency staff for the matched work.
    WorkRequested,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchRelationship {
    OwnSubmission,
    SameAsCurrentVersion,
    OwnWork,
    OtherWork,
    Unknown,
}

impl HubError {
    /// An answer this CLI can't read, with no `Retry-After`.
    pub(crate) fn unexpected(status: u16, detail: impl Into<String>) -> HubError {
        HubError::Unexpected {
            status,
            detail: detail.into(),
            retry_after: None,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            HubError::Api(err) | HubError::Unauthorized(err) | HubError::UpgradeRequired(err) => {
                &err.code
            }
            HubError::RateLimited { .. } => "rate_limited",
            HubError::Network(_) => "hub_unreachable",
            HubError::Untrusted(_) => "tls_untrusted",
            HubError::Unexpected { .. } => "hub_response_invalid",
            HubError::Unsendable(_) => "answers_invalid",
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            HubError::Api(err) | HubError::Unauthorized(err) | HubError::UpgradeRequired(err) => {
                Some(err.status)
            }
            HubError::Unexpected { status, .. } => Some(*status),
            HubError::RateLimited { .. }
            | HubError::Network(_)
            | HubError::Untrusted(_)
            | HubError::Unsendable(_) => None,
        }
    }

    pub fn next(&self) -> Next {
        match self {
            HubError::Api(err)
                if err.code == "answers_invalid"
                    && !err.errors.is_empty()
                    && err.errors.iter().all(FieldError::is_missing_coauthor_email) =>
            {
                next::COAUTHOR_EMAILS
            }
            HubError::Api(err) if err.code == "duplicate_file" => match &err.duplicate {
                Some(found) => next::for_duplicate(found.relationship),
                None => next::for_code(self.code(), self.status()),
            },
            _ => next::for_code(self.code(), self.status()),
        }
    }

    pub fn json(&self) -> Value {
        let mut json = self.bare_json();
        if let Some(error) = json["error"].as_object_mut() {
            self.next().add_to(error);
        }
        json
    }

    fn bare_json(&self) -> Value {
        match self {
            HubError::Api(err) if err.code == "submission_cap_reached" => {
                // The message carries the wait in words, which `next` points the researcher to.
                let mut body = err.body.clone();
                if let Some(body) = body.as_object_mut() {
                    body.insert("message".into(), self.to_string().into());
                }
                json!({ "error": body })
            }
            HubError::Unauthorized(err) => {
                // The same sentence stderr prints; Hub's code stays.
                let mut body = err.body.clone();
                if let Some(body) = body.as_object_mut() {
                    body.insert("message".into(), self.to_string().into());
                }
                json!({ "error": body })
            }
            HubError::Api(err) | HubError::UpgradeRequired(err) => {
                json!({ "error": err.body })
            }
            HubError::Unsendable(errors) => json!({ "error": {
                "code": self.code(),
                "message": self.to_string(),
                "errors": errors.iter().map(|e| json!({
                    "path": e.path, "code": e.code, "message": e.message,
                })).collect::<Vec<_>>(),
            }}),
            HubError::RateLimited { .. }
            | HubError::Network(_)
            | HubError::Untrusted(_)
            | HubError::Unexpected { .. } => {
                json!({ "error": { "code": self.code(), "message": self.to_string() } })
            }
        }
    }

    /// Hub's error code comes first: a 429 `submission_cap_reached` is a refusal to wait out,
    /// not a rate limit to retry. Any other 429 is a rate limit, whatever its body: Cloudflare's
    /// is `{"error": "rate limited"}`, with a string.
    pub(super) fn from_response(status: u16, body: &[u8], retry_after: Option<Duration>) -> Self {
        let raw = serde_json::from_slice::<Value>(body).ok();
        let parsed = raw.as_ref().and_then(|raw| {
            let envelope = serde_json::from_value::<wire::ErrorV1>(raw.clone()).ok()?;
            Some((envelope.error, raw.get("error")?.clone()))
        });
        let capped = parsed
            .as_ref()
            .is_some_and(|(wire, _)| wire.code == "submission_cap_reached");
        if status == 429 && !capped {
            return HubError::RateLimited { retry_after };
        }
        let unavailable = matches!(status, 502..=504);
        let Some((wire, body_json)) = parsed else {
            let detail = match raw.as_ref().and_then(|raw| raw.get("error")?.as_str()) {
                Some(text) => text.to_owned(),
                None => snippet(body),
            };
            return HubError::Unexpected {
                status,
                detail,
                retry_after: unavailable.then_some(retry_after).flatten(),
            };
        };
        if wire.code == "rate_limited" {
            return HubError::RateLimited { retry_after };
        }
        let mut err = Box::new(ApiError::from_wire(status, wire, body_json));
        if unavailable || capped {
            err.retry_after = retry_after;
        }
        if capped && let (Some(wait), Some(body)) = (retry_after, err.body.as_object_mut()) {
            body.insert("retry_after".into(), wait.as_secs().into());
        }
        match status {
            401 => HubError::Unauthorized(err),
            426 => HubError::UpgradeRequired(err),
            _ => HubError::Api(err),
        }
    }
}

/// A refusal the CLI can tell before asking Hub, in Hub's own words and code.
pub(crate) fn refusal(status: u16, code: &str, message: &str) -> HubError {
    let body = json!({ "error": { "code": code, "message": message } });
    HubError::from_response(status, body.to_string().as_bytes(), None)
}

impl fmt::Display for HubError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HubError::Api(err) => {
                if err.code == "token_permission" {
                    write!(
                        f,
                        "{} can't do that (token_permission).",
                        named_token(err.token_hint.as_deref())
                    )?;
                } else {
                    write!(f, "{}", coded(&err.message, &err.code))?;
                }
                if let Some(reason) = &err.reason {
                    write!(f, "\n  reason: {reason}")?;
                }
                if let Some(at) = &err.next_review_at {
                    write!(f, "\n  next_review_at: {at}")?;
                }
                if let Some(version) = &err.work_version_id {
                    write!(f, "\n  work_version_id: {version}")?;
                }
                if let Some(finding) = &err.review_finding_id {
                    write!(
                        f,
                        "\n  review_finding_id: {}",
                        super::byline::printable(finding)
                    )?;
                }
                for path in &err.paths {
                    write!(f, "\n  {path}")?;
                }
                if err.code == "submission_cap_reached" {
                    if let Some(cap) = err.cap {
                        write!(
                            f,
                            " Hub takes {cap} new submissions per account in 24 hours."
                        )?;
                    }
                    match err.retry_after {
                        Some(wait) => write!(f, " Submit again in {}.", in_words(wait))?,
                        None => write!(
                            f,
                            " Hub counts the last 24 hours, so submit again once your oldest \
                             submission in them is 24 hours old."
                        )?,
                    }
                }
                write_field_errors(f, &err.errors)
            }
            HubError::Unauthorized(err) => {
                write!(f, "Hub didn't accept VALENCY_TOKEN ({}).", err.code)
            }
            HubError::UpgradeRequired(err) => {
                write!(f, "This CLI is too old for Hub")?;
                if let Some(min) = &err.min_version {
                    write!(f, ", which needs {min} or later")?;
                }
                write!(f, " ({}).", err.code)
            }
            HubError::RateLimited { .. } => {
                write!(f, "Hub is rate limiting requests ({}).", self.code())
            }
            HubError::Network(detail) => write!(f, "Couldn't reach Hub: {detail}"),
            HubError::Untrusted(detail) => write!(
                f,
                "Couldn't check Hub's TLS certificate against this system's CA certificates \
                 (tls_untrusted): {detail}"
            ),
            HubError::Unexpected { status, detail, .. } => write!(
                f,
                "Hub answered HTTP {status}, and this CLI couldn't read the answer: {detail}"
            ),
            HubError::Unsendable(errors) => {
                write!(f, "Some answers need fixing. Each error names the field.")?;
                write_field_errors(f, errors)
            }
        }
    }
}

/// The one form for a message and its code: the code goes before the closing full stop, as in
/// "Hub didn't accept VALENCY_TOKEN (cli_token_invalid)." A message with no stop gets one.
pub(crate) fn coded(message: &str, code: &str) -> String {
    let message = message.trim_end();
    match message.char_indices().last() {
        Some((i, stop @ ('.' | '!' | '?'))) => format!("{} ({code}){stop}", &message[..i]),
        _ => format!("{message} ({code})."),
    }
}

fn write_field_errors(f: &mut fmt::Formatter<'_>, errors: &[FieldError]) -> fmt::Result {
    for err in errors {
        write!(f, "\n  {}: {}", err.path, coded(&err.message, &err.code))?;
    }
    Ok(())
}

/// `VALENCY_TOKEN (tok_AbCd…Qex8)`, or just `VALENCY_TOKEN` when there is no hint.
pub fn named_token(hint: Option<&str>) -> String {
    match hint {
        Some(hint) => format!("VALENCY_TOKEN ({hint})"),
        None => "VALENCY_TOKEN".to_owned(),
    }
}

impl ApiError {
    fn from_wire(status: u16, wire: wire::ErrorBodyV1, body: Value) -> Self {
        ApiError {
            status,
            code: wire.code,
            message: wire.message,
            errors: wire
                .errors
                .unwrap_or_default()
                .into_iter()
                .map(|e| FieldError {
                    path: e.path,
                    code: e.code,
                    message: e.message,
                })
                .collect(),
            paths: wire.paths.unwrap_or_default(),
            reason: wire.reason,
            submission_status: wire.submission_status.map(SubmissionState::from),
            duplicate: wire.match_.map(DuplicateMatch::from),
            question: wire.finding_id.map(|finding| {
                use super::QuestionAnswer as Q;
                use wire::AllowedAnswerV1Answer as A;
                Question {
                    finding,
                    allowed: wire
                        .allowed_answers
                        .iter()
                        .flatten()
                        .filter_map(|allowed| {
                            let answer = match allowed.answer {
                                A::NewVersion => Q::NewVersion,
                                A::DifferentWork => Q::DifferentWork,
                                A::RequestWork => Q::RequestWork,
                                A::Unknown => return None,
                            };
                            Some((answer, allowed.note_required))
                        })
                        .collect(),
                }
            }),
            notice_status: wire.notice_status.map(|status| {
                use wire::ErrorBodyV1NoticeStatus as S;
                match status {
                    S::Unanswered => NoticeStatus::Unanswered,
                    S::WorkRequested => NoticeStatus::WorkRequested,
                    S::Unknown => NoticeStatus::Unknown,
                }
            }),
            min_version: wire.min_version,
            cap: wire.cap,
            retry_after: None,
            next_review_at: wire.next_review_at,
            work_version_id: wire.work_version_id.map(super::WorkVersionId),
            review_finding_id: wire.review_finding_id,
            body,
            token_hint: None,
        }
    }
}

impl From<wire::IntegrityMatchV1> for DuplicateMatch {
    fn from(wire: wire::IntegrityMatchV1) -> Self {
        use wire::IntegrityMatchV1Relationship as R;
        DuplicateMatch {
            relationship: match wire.relationship {
                R::OwnSubmission => MatchRelationship::OwnSubmission,
                R::SameAsCurrentVersion => MatchRelationship::SameAsCurrentVersion,
                R::OwnWork => MatchRelationship::OwnWork,
                R::OtherWork => MatchRelationship::OtherWork,
                R::Unknown => MatchRelationship::Unknown,
            },
            submission: wire
                .submission
                .map(|s| (SubmissionId(s.id), SubmissionState::from(s.status))),
            work_version: wire.work.as_ref().and_then(|w| w.version_number),
            work_url: wire.work.as_ref().and_then(|w| w.url.clone()),
            // Printed on the terminal, and for `other_work` another researcher's words.
            work: wire
                .work
                .map(|w| (WorkId(w.id), super::byline::printable(&w.title))),
        }
    }
}

#[derive(Debug, Clone)]
pub enum UploadError {
    Network(String),
    /// S3 refused the upload, for example 403 once the presigned POST has expired.
    Rejected {
        status: u16,
        detail: String,
    },
}

impl UploadError {
    pub fn code(&self) -> &'static str {
        "upload_failed"
    }
}

impl fmt::Display for UploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UploadError::Network(detail) => write!(f, "The upload didn't reach storage: {detail}"),
            UploadError::Rejected { status, detail } => {
                write!(f, "Storage refused the upload with HTTP {status}: {detail}")
            }
        }
    }
}

/// A request that never reached Hub. A TLS trust failure is its own error: no wait fixes it.
pub(crate) fn no_answer(err: &reqwest::Error) -> HubError {
    if tls_untrusted(err) {
        HubError::Untrusted(chain(err))
    } else {
        HubError::Network(chain(err))
    }
}

/// rustls's own errors, wherever they sit in the chain. An `io::Error` hides the error it wraps
/// from `source()`, and a handshake failure arrives as an `io::Error` inside another, so every
/// one is opened down to what it holds.
fn tls_untrusted(err: &(dyn std::error::Error + 'static)) -> bool {
    let mut cause = Some(err);
    while let Some(current) = cause {
        let mut level = Some(current);
        while let Some(error) = level {
            if error
                .downcast_ref::<rustls::Error>()
                .is_some_and(is_trust_failure)
            {
                return true;
            }
            level = error
                .downcast_ref::<std::io::Error>()
                .and_then(std::io::Error::get_ref)
                .map(|inner| inner as &(dyn std::error::Error + 'static));
        }
        cause = current.source();
    }
    false
}

fn is_trust_failure(err: &rustls::Error) -> bool {
    match err {
        rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer) => true,
        // rustls-platform-verifier's empty trust store, which it reports as a general error.
        rustls::Error::General(message) => message.contains("CA certificates"),
        _ => false,
    }
}

/// A network error with its causes, which reqwest's own message leaves out.
pub(crate) fn chain(err: &reqwest::Error) -> String {
    let mut out = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        out += &format!(": {cause}");
        source = cause.source();
    }
    out
}

pub(super) fn snippet(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match text.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None if text.is_empty() => "an empty body".to_owned(),
        None => text,
    }
}

/// `Retry-After` is the least Hub needs, so the minutes round up, never down.
fn in_words(wait: Duration) -> String {
    let minutes = wait.as_secs().div_ceil(60).max(1);
    let (hours, minutes) = (minutes / 60, minutes % 60);
    let unit = |n: u64, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
    match (hours, minutes) {
        (0, m) => unit(m, "minute"),
        (h, 0) => unit(h, "hour"),
        (h, m) => format!("{} {}", unit(h, "hour"), unit(m, "minute")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tls_trust_failure_is_told_apart_from_the_network() {
        #[derive(Debug)]
        struct Wrapped(Box<dyn std::error::Error + Send + Sync>);
        impl fmt::Display for Wrapped {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("builder error")
            }
        }
        impl std::error::Error for Wrapped {
            fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
                Some(&*self.0)
            }
        }
        let empty_store = Wrapped(Box::new(rustls::Error::General(
            "No CA certificates were loaded from the system".into(),
        )));
        // As a real handshake reports it: an `io::Error` inside an `io::Error`.
        let unknown_issuer = Wrapped(Box::new(std::io::Error::other(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer),
        ))));
        let refused = Wrapped(Box::new(std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused,
        )));
        let expired = Wrapped(Box::new(rustls::Error::InvalidCertificate(
            rustls::CertificateError::Expired,
        )));

        assert!(tls_untrusted(&empty_store));
        assert!(tls_untrusted(&unknown_issuer));
        assert!(!tls_untrusted(&refused));
        assert!(!tls_untrusted(&expired));
        let next = HubError::Untrusted("x".into()).next();
        assert_eq!((next.who, next.retry), (next::Who::Researcher, false));
        assert!(next.step.contains("ca-certificates"), "{}", next.step);
        assert!(HubError::Network("x".into()).next().retry);
    }

    #[test]
    fn a_code_goes_before_the_closing_stop() {
        assert_eq!(coded("Hub says no.", "x"), "Hub says no (x).");
        assert_eq!(coded("Really? ", "x"), "Really (x)?");
        assert_eq!(
            coded("valency.toml:2:3: bad", "x"),
            "valency.toml:2:3: bad (x)."
        );
    }

    #[test]
    fn missing_coauthor_emails_alone_are_the_researchers_to_give() {
        let refusal = |errors: serde_json::Value| {
            let body = serde_json::json!({ "error": {
                "code": "answers_invalid", "message": "Some answers need fixing.", "errors": errors,
            }});
            HubError::from_response(422, body.to_string().as_bytes(), None).next()
        };
        let email = |i: u32| {
            serde_json::json!({
                "path": format!("authors[{i}].email"), "code": "missing", "message": "Co-authors need an email.",
            })
        };
        let license = serde_json::json!({ "path": "license", "code": "unknown", "message": "No." });

        assert_eq!(
            refusal(serde_json::json!([email(1), email(2)])),
            next::COAUTHOR_EMAILS
        );
        assert_eq!(
            refusal(serde_json::json!([email(1), license])),
            next::for_code("answers_invalid", Some(422))
        );
        let bad_email =
            serde_json::json!({ "path": "authors[1].email", "code": "invalid", "message": "No." });
        assert_eq!(
            refusal(serde_json::json!([bad_email])).who,
            next::Who::Agent
        );
    }

    #[test]
    fn an_outage_keeps_its_retry_after_whatever_its_body() {
        let wait = Some(Duration::from_secs(120));
        let envelope = json!({ "error": { "code": "hub_unavailable", "message": "Down." } });
        for status in [502, 503, 504] {
            let HubError::Api(api) =
                HubError::from_response(status, envelope.to_string().as_bytes(), wait)
            else {
                panic!("{status}")
            };
            assert_eq!(api.retry_after, wait);
            let HubError::Unexpected { retry_after, .. } =
                HubError::from_response(status, b"<html>Bad gateway</html>", wait)
            else {
                panic!("{status}")
            };
            assert_eq!(retry_after, wait);
        }
        let HubError::Unexpected { retry_after, .. } = HubError::from_response(500, b"oops", wait)
        else {
            panic!()
        };
        assert_eq!(retry_after, None);
    }

    #[test]
    fn a_review_refusal_prints_the_ids_to_recover_with() {
        let body = json!({ "error": {
            "code": "review_finding_not_found", "message": "No such finding.",
            "review_finding_id": "weak\u{1b}[31mness-9",
            "work_version_id": "64cc46fe-4739-47ed-9918-38a08c649407",
        }});
        let text = HubError::from_response(422, body.to_string().as_bytes(), None).to_string();
        assert!(
            text.contains("work_version_id: 64cc46fe-4739-47ed-9918-38a08c649407"),
            "{text}"
        );
        assert!(
            text.contains("review_finding_id: weak [31mness-9"),
            "{text}"
        );
        assert!(!text.contains('\u{1b}'), "{text}");
    }

    #[test]
    fn a_wait_reads_in_words_rounded_up() {
        let words = |seconds| in_words(Duration::from_secs(seconds));
        assert_eq!(words(0), "1 minute");
        assert_eq!(words(59), "1 minute");
        assert_eq!(words(61), "2 minutes");
        assert_eq!(words(3600), "1 hour");
        assert_eq!(words(8940), "2 hours 29 minutes");
        assert_eq!(words(8941), "2 hours 30 minutes");
        assert_eq!(words(5 * 3600), "5 hours");
    }
}
