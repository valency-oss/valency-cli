use std::fmt;
use std::time::Duration;

use reqwest::header::{ETAG, HeaderMap, IF_MATCH, RETRY_AFTER};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, RequestBuilder, Response};
use serde::de::DeserializeOwned;
use url::Url;

use tokio::time::Instant;

use super::error::{chain, no_answer, snippet};
use super::{convert, wire, *};
use crate::cli::CliError;

const DEFAULT_HUB: &str = "https://hub.valency.io";
const UPLOAD_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const REVIEW_FILES_TIMEOUT: Duration = Duration::from_secs(5 * 60);

pub struct Hub {
    http: reqwest::Client,
    base: Url,
    token: Token,
    rate_limit: RateLimitWait,
}

/// Cloudflare limits `/api/*` per IP over 10 s windows, so a minute is several windows.
struct RateLimitWait {
    budget: Duration,
    first_backoff: Duration,
    max_backoff: Duration,
}

impl Default for RateLimitWait {
    fn default() -> Self {
        RateLimitWait {
            budget: Duration::from_secs(60),
            first_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(10),
        }
    }
}

pub struct Token(String);

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(…)")
    }
}

impl Token {
    pub fn parse(raw: Option<String>) -> Result<Token, CliError> {
        let token = raw.map(|t| t.trim().to_owned()).unwrap_or_default();
        if token.is_empty() {
            return Err(CliError::TokenMissing);
        }
        if !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(CliError::TokenMalformed);
        }
        Ok(Token(token))
    }

    /// The token as Hub's token list shows it, `tok_AbCd…Qex8`, and never more of it: a token
    /// short enough for the hint to be most of it gets none.
    pub fn hint(&self) -> Option<String> {
        let t = &self.0;
        (t.len() >= 24).then(|| format!("tok_{}…{}", &t[4..8], &t[t.len() - 4..]))
    }
}

impl Hub {
    pub fn from_env() -> Result<Self, CliError> {
        let token = Token::parse(std::env::var("VALENCY_TOKEN").ok())?;
        let base = std::env::var("VALENCY_HUB_URL").unwrap_or_else(|_| DEFAULT_HUB.into());
        Hub::new(&base, token)
    }

    pub fn new(base: &str, token: Token) -> Result<Self, CliError> {
        let invalid = |reason: String| CliError::HubUrlInvalid(format!("{base:?}: {reason}"));
        let mut base: Url = base.trim().parse().map_err(|e| invalid(format!("{e}")))?;
        if !may_carry_token(&base) {
            return Err(invalid("use an https:// URL".into()));
        }
        if !base.path().ends_with('/') {
            base.set_path(&format!("{}/", base.path()));
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("valency-cli/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if !may_carry_token(attempt.url()) {
                    let refused =
                        format!("refused a redirect to {}: Hub needs https", attempt.url());
                    attempt.error(refused)
                } else if attempt.previous().len() >= 10 {
                    attempt.error("too many redirects")
                } else {
                    attempt.follow()
                }
            }))
            .build()
            .map_err(|e| CliError::Hub(no_answer(&e)))?;
        Ok(Hub {
            http,
            base,
            token,
            rate_limit: RateLimitWait::default(),
        })
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let url = self
            .base
            .join(&format!("api/cli/v1/{path}"))
            .expect("a relative path joins onto an http URL");
        self.request_url(method, url)
    }

    fn request_url(&self, method: Method, url: Url) -> RequestBuilder {
        self.http.request(method, url).bearer_auth(&self.token.0)
    }

    fn api_url(&self, segments: &[&str]) -> Url {
        let mut url = self
            .base
            .join("api/cli/v1/")
            .expect("a relative path joins onto an http URL");
        url.path_segments_mut()
            .expect("an http URL has path segments")
            .pop_if_empty()
            .extend(segments);
        url
    }

    pub async fn work_versions(&self, work: &WorkKey) -> Result<WorkVersions, HubError> {
        let key = work.to_string();
        let url = self.api_url(&["works", &key, "versions"]);
        let response = self.send_once(self.request_url(Method::GET, url)).await?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| no_answer(&e))?;
        let versions: wire::WorkVersionsV1 = decode_private_json(&body, status, "versions")?;
        if let Ok(id) = uuid::Uuid::parse_str(&key)
            && id != versions.work_id
        {
            return Err(HubError::unexpected(
                status,
                "the version history belongs to a different work".to_owned(),
            ));
        }
        WorkVersions::try_from(versions).map_err(|detail| HubError::unexpected(status, detail))
    }

    /// A 429 is refused before Hub acts on the request, so sending it again is safe for every
    /// method.
    async fn send(&self, mut request: RequestBuilder) -> Result<Response, HubError> {
        let limits = &self.rate_limit;
        let mut first_refused = None;
        let mut backoff = limits.first_backoff;
        loop {
            let again = request.try_clone();
            let result = self.send_once(request).await;
            let Err(HubError::RateLimited { retry_after }) = &result else {
                return result;
            };
            let pause = retry_after.map_or(backoff, |after| after.max(backoff));
            let (Some(next), true) = (
                again,
                in_budget(
                    *first_refused.get_or_insert_with(Instant::now),
                    pause,
                    limits.budget,
                ),
            ) else {
                return result;
            };
            tokio::time::sleep(pause).await;
            backoff = (backoff * 2).min(limits.max_backoff);
            request = next;
        }
    }

    async fn send_once(&self, request: RequestBuilder) -> Result<Response, HubError> {
        let response = request.send().await.map_err(|e| no_answer(&e))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let retry_after = retry_after(response.headers(), jiff::Timestamp::now());
        let body = response.bytes().await.map_err(|e| no_answer(&e))?;
        let mut err = HubError::from_response(status.as_u16(), &body, retry_after);
        if let HubError::Api(api) = &mut err
            && api.code == "token_permission"
        {
            api.token_hint = self.token.hint();
        }
        Err(err)
    }

    async fn read_review<T: DeserializeOwned>(
        response: Response,
    ) -> Result<(T, u16, Option<String>), HubError> {
        let status = response.status().as_u16();
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        let body = response.bytes().await.map_err(|e| no_answer(&e))?;
        let parsed = decode_private_json(&body, status, "reviews")?;
        Ok((parsed, status, etag))
    }

    async fn read<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, HubError> {
        let response = self.send(request).await?;
        let status = response.status().as_u16();
        let body = response.bytes().await.map_err(|e| no_answer(&e))?;
        serde_json::from_slice(&body)
            .map_err(|e| HubError::unexpected(status, format!("{e}, in {}", snippet(&body))))
    }
}

fn decode_private_json<T: DeserializeOwned>(
    body: &[u8],
    status: u16,
    subject: &str,
) -> Result<T, HubError> {
    serde_json::from_slice(body).map_err(|e| {
        HubError::unexpected(
            status,
            format!(
                "the {subject}' JSON doesn't match this CLI ({:?} error at line {}, column {})",
                e.classify(),
                e.line(),
                e.column()
            ),
        )
    })
}

/// The budget runs on the clock from the first 429, so slow answers spend it as well as waits.
fn in_budget(first_refused: Instant, pause: Duration, budget: Duration) -> bool {
    first_refused.elapsed().saturating_add(pause) <= budget
}

fn retry_after(headers: &HeaderMap, now: jiff::Timestamp) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = jiff::fmt::rfc2822::DateTimeParser::new()
        .parse_timestamp(value)
        .ok()?;
    Some(Duration::try_from(at.duration_since(now)).unwrap_or(Duration::ZERO))
}

fn may_carry_token(url: &Url) -> bool {
    let local = match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    };
    url.scheme() == "https" || url.scheme() == "http" && local
}

impl HubApi for Hub {
    fn token_hint(&self) -> Option<String> {
        self.token.hint()
    }

    async fn whoami(&self) -> Result<WhoAmI, HubError> {
        let w: wire::WhoAmIv1 = self.read(self.request(Method::GET, "whoami")).await?;
        Ok(w.into())
    }

    async fn reference(&self) -> Result<Reference, HubError> {
        let w: wire::ReferenceV1 = self.read(self.request(Method::GET, "reference")).await?;
        Ok(w.into())
    }

    async fn draft_authors(&self, tex: &[TexHead]) -> Result<AuthorDraft, HubError> {
        let request = self
            .request(Method::POST, "authors/draft")
            .json(&convert::draft_request(tex));
        let w: wire::DraftV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn check(&self, answers: &Answers, target: Option<WorkId>) -> Result<(), HubError> {
        let body = convert::check(answers, target)?;
        self.send(self.request(Method::POST, "check").json(&body))
            .await?;
        Ok(())
    }

    async fn create_submission(
        &self,
        archive: &Packed,
        target: Option<WorkId>,
        paper: Option<&Choice>,
    ) -> Result<Created, HubError> {
        let request = self
            .request(Method::POST, "submissions")
            .json(&convert::create(archive, target, paper));
        let w: wire::CreatedV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn submission(&self, id: SubmissionId) -> Result<SubmissionStatus, HubError> {
        let request = self.request(Method::GET, &format!("submissions/{id}"));
        let w: wire::SubmissionStatusV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn metadata(&self, id: SubmissionId) -> Result<(Metadata, Etag), HubError> {
        let request = self.request(Method::GET, &format!("submissions/{id}/metadata"));
        let read: serde_json::Value = self.read(request).await?;
        Metadata::from_read(read).map_err(|e| HubError::unexpected(200, e.to_string()))
    }

    async fn save_metadata(
        &self,
        id: SubmissionId,
        metadata: &Metadata,
        etag: &Etag,
    ) -> Result<(), HubError> {
        let request = self
            .request(Method::PATCH, &format!("submissions/{id}"))
            .header(IF_MATCH, &etag.0)
            .json(&metadata.patch());
        self.send(request).await?;
        Ok(())
    }

    async fn finalize(
        &self,
        id: SubmissionId,
        answers: &Answers,
    ) -> Result<SubmissionStatus, HubError> {
        let request = self
            .request(Method::POST, &format!("submissions/{id}/finalize"))
            .json(&convert::finalize(answers)?);
        let w: wire::SubmissionStatusV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn answer_question(
        &self,
        id: SubmissionId,
        answer: &QuestionReply,
    ) -> Result<Answered, HubError> {
        let request = self
            .request(Method::POST, &format!("submissions/{id}/integrity-answer"))
            .json(&convert::question_reply(answer));
        let w: wire::IntegrityAnsweredV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn save_review_choice(
        &self,
        id: SubmissionId,
        choice: ReviewChoice,
    ) -> Result<ReviewReceipt, HubError> {
        let request = self
            .request(Method::PUT, &format!("submissions/{id}/review-choice"))
            .json(&convert::review_choice(choice));
        let w: wire::ReviewChoiceSavedV1 = self.read(request).await?;
        Ok(w.into())
    }

    async fn discard(&self, id: SubmissionId) -> Result<(), HubError> {
        self.send(self.request(Method::DELETE, &format!("submissions/{id}")))
            .await?;
        Ok(())
    }

    async fn work(&self, id: WorkId) -> Result<Work, HubError> {
        let w: wire::WorkV1 = self
            .read(self.request(Method::GET, &format!("works/{id}")))
            .await?;
        Work::try_from(w).map_err(|detail| HubError::unexpected(200, detail))
    }

    async fn upload(&self, to: &PresignedPost, archive: &Packed) -> Result<(), UploadError> {
        let form = to
            .fields
            .iter()
            .fold(Form::new(), |form, (name, value)| {
                form.text(name.clone(), value.clone())
            })
            .part(
                "file",
                Part::bytes(archive.bytes.clone())
                    .file_name("archive.tar.gz")
                    .mime_str("application/gzip")
                    .expect("a valid media type"),
            );
        let response = self
            .http
            .post(&to.url)
            .timeout(UPLOAD_TIMEOUT)
            .multipart(form)
            .send()
            .await
            .map_err(|e| UploadError::Network(chain(&e)))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let body = response.bytes().await.unwrap_or_default();
        Err(UploadError::Rejected {
            status: status.as_u16(),
            detail: snippet(&body),
        })
    }

    async fn reviews(
        &self,
        selector: &ReviewSelector,
        view: ReviewReadView,
        request: Option<ReviewRequestId>,
    ) -> Result<ReviewSnapshot, HubError> {
        let (collection, id) = match selector {
            ReviewSelector::Work(key) => ("works", key.to_string()),
            ReviewSelector::Version(v) => ("work-versions", v.to_string()),
            ReviewSelector::Submission(s) => ("submissions", s.to_string()),
        };
        let mut url = self.api_url(&[collection, &id, "reviews"]);
        {
            let mut query = url.query_pairs_mut();
            query.append_pair("view", view.key());
            if let Some(request) = request {
                query.append_pair("request_id", &request.to_string());
            }
        }
        let response = self.send_once(self.request_url(Method::GET, url)).await?;
        let (w, status, _): (wire::ReviewSnapshotV1, _, _) = Self::read_review(response).await?;
        let snapshot =
            convert::review_snapshot(w).map_err(|detail| HubError::unexpected(status, detail))?;
        match (view, &snapshot.contents) {
            (ReviewReadView::Full, ReviewContents::Headers(_)) => Err(HubError::unexpected(
                status,
                "a full read came back without items",
            )),
            _ => Ok(snapshot),
        }
    }

    async fn post_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        new: &NewResponse,
    ) -> Result<PostedResponse, HubError> {
        let path = format!("{}/reviews/{review}/responses", scope.path());
        let request = self
            .request(Method::POST, &path)
            .json(&convert::new_response(new));
        let (w, status, etag): (wire::ReviewResponseV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        let created = match status {
            201 => true,
            200 => false,
            other => return Err(receipt_invalid(other, "a post answers 201 or 200")),
        };
        let response: ReviewResponse = with_etag(w.into(), etag);
        if response.id != new.id {
            return Err(receipt_invalid(status, "the answer names another response"));
        }
        Ok(PostedResponse { response, created })
    }

    async fn edit_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
        patch: &ResponsePatch,
    ) -> Result<ReviewResponse, HubError> {
        let path = format!("{}/reviews/{review}/responses/{response}", scope.path());
        let request = self
            .request(Method::PATCH, &path)
            .header(IF_MATCH, revision.if_match())
            .json(&convert::response_patch(patch));
        let (w, status, etag): (wire::ReviewResponseV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        if status != 200 {
            return Err(receipt_invalid(status, "an edit answers 200"));
        }
        let edited: ReviewResponse = with_etag(w.into(), etag);
        if edited.id != response {
            return Err(receipt_invalid(status, "the answer names another response"));
        }
        Ok(edited)
    }

    async fn delete_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
    ) -> Result<(), HubError> {
        let path = format!("{}/reviews/{review}/responses/{response}", scope.path());
        let request = self
            .request(Method::DELETE, &path)
            .header(IF_MATCH, revision.if_match());
        let status = self.send(request).await?.status().as_u16();
        if status != 204 {
            return Err(receipt_invalid(status, "a delete answers 204"));
        }
        Ok(())
    }

    async fn set_review_responses_done(
        &self,
        scope: ReviewScope,
        change: &CompletionChange,
    ) -> Result<Option<ResponsesDone>, HubError> {
        let path = format!("{}/review-responses-done", scope.path());
        let request = self
            .request(Method::PUT, &path)
            .json(&convert::completion(change));
        let (w, status, _): (wire::ReviewResponsesDoneResultV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        if status != 200 {
            return Err(receipt_invalid(status, "the done mark answers 200"));
        }
        let done = w.responses_done.map(ResponsesDone::from);
        match (change, &done) {
            (CompletionChange::Acknowledge(_), None) => {
                Err(receipt_invalid(status, "the answer has no done mark"))
            }
            (CompletionChange::Clear, Some(_)) => {
                Err(receipt_invalid(status, "the answer still has a done mark"))
            }
            _ => Ok(done),
        }
    }

    async fn request_valency_review(
        &self,
        scope: ReviewScope,
    ) -> Result<RequestedReview, HubError> {
        let path = format!("{}/valency-review", scope.path());
        let request = self.request(Method::POST, &path);
        let (w, status, _): (wire::ValencyReviewRequestedV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        if !matches!(status, 200 | 201) {
            return Err(receipt_invalid(
                status,
                "requesting a review answers 201 or 200",
            ));
        }
        let requested =
            convert::requested_review(w).map_err(|detail| receipt_invalid(status, &detail))?;
        if requested.target.scope() != scope {
            return Err(receipt_invalid(status, "the answer names another target"));
        }
        if matches!(
            requested.lifecycle,
            ReviewLifecycle::Published | ReviewLifecycle::Retracted | ReviewLifecycle::Replaced
        ) {
            return Err(receipt_invalid(
                status,
                "a review request receipt cannot name a closed version",
            ));
        }
        match (status, requested.outcome, &requested.request) {
            (201, ValencyReviewOutcome::Requested, Some(req))
            | (200, ValencyReviewOutcome::Existing, Some(req)) => {
                if matches!(req.stage, RequestStage::Failed | RequestStage::Cancelled) {
                    return Err(receipt_invalid(
                        status,
                        "a requested or existing review receipt cannot carry a failed or \
                         cancelled request",
                    ));
                }
                Ok(requested)
            }
            (200, ValencyReviewOutcome::AwaitingParse, None)
            | (200 | 201, ValencyReviewOutcome::Unknown, _) => Ok(requested),
            (_, ValencyReviewOutcome::Requested | ValencyReviewOutcome::Existing, None) => {
                Err(receipt_invalid(
                    status,
                    "a requested or existing review receipt must carry a request",
                ))
            }
            (_, ValencyReviewOutcome::AwaitingParse, Some(_)) => Err(receipt_invalid(
                status,
                "an awaiting_parse receipt cannot carry a request",
            )),
            _ => Err(receipt_invalid(
                status,
                "HTTP status does not match the review request outcome",
            )),
        }
    }

    async fn open_review_upload(&self, collection: CollectionId) -> Result<ReviewUpload, HubError> {
        let path = format!("collections/{collection}/review-uploads");
        let request = self.request(Method::POST, &path);
        let (w, status, _): (wire::ReviewUploadV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        let upload = ReviewUpload::from(w);
        if upload.collection != collection {
            return Err(receipt_invalid(
                status,
                "the answer names another collection",
            ));
        }
        Ok(upload)
    }

    async fn add_review_files(
        &self,
        upload: ReviewUploadId,
        batch: &ReviewFileBatch,
    ) -> Result<Vec<ReviewFileOutcome>, HubError> {
        let request = self
            .request(Method::POST, &format!("review-uploads/{upload}/reviews"))
            .timeout(REVIEW_FILES_TIMEOUT)
            .json(&batch.body());
        let (w, status, _): (wire::ReviewFilesResultV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        batch
            .outcomes(w)
            .map_err(|why| receipt_invalid(status, why))
    }

    async fn review_uploads(
        &self,
        collection: CollectionId,
    ) -> Result<Vec<ReviewUpload>, HubError> {
        let path = format!("collections/{collection}/review-uploads");
        let request = self.request(Method::GET, &path);
        let (w, _, _): (wire::ReviewUploadsV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        Ok(w.uploads.into_iter().map(ReviewUpload::from).collect())
    }

    async fn review_upload(&self, upload: ReviewUploadId) -> Result<ReviewUpload, HubError> {
        let request = self.request(Method::GET, &format!("review-uploads/{upload}"));
        let (w, status, _): (wire::ReviewUploadV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        let found = ReviewUpload::from(w);
        if found.id != upload {
            return Err(HubError::unexpected(
                status,
                "the answer names another upload",
            ));
        }
        Ok(found)
    }

    async fn remove_review_upload(&self, upload: ReviewUploadId) -> Result<i64, HubError> {
        let request = self.request(Method::DELETE, &format!("review-uploads/{upload}"));
        let (w, status, _): (wire::ReviewUploadRemovedV1, _, _) =
            Self::read_review(self.send(request).await?).await?;
        if ReviewUploadId(w.id) != upload {
            return Err(receipt_invalid(status, "the answer names another upload"));
        }
        Ok(w.reviews)
    }
}

fn receipt_invalid(status: u16, why: &str) -> HubError {
    HubError::unexpected(status, format!("not a receipt for this write: {why}"))
}

fn with_etag(mut response: ReviewResponse, etag: Option<String>) -> ReviewResponse {
    if response.viewer_can_edit && response.revision.is_none() {
        response.revision = etag.and_then(|tag| ResponseRevision::from_wire(&tag));
    }
    response
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use wiremock::matchers::{body_json, body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

    use super::*;
    use crate::archive;
    use crate::hub::fake::{self, SUBMISSION, WORK};
    use crate::hub::tests::example;

    const TOKEN: &str = "tok_AbCdEfGhIjKlMnOpQex8";

    fn hub(server: &MockServer) -> Hub {
        Hub::new(&server.uri(), Token::parse(Some(TOKEN.into())).unwrap()).unwrap()
    }

    fn answers() -> Answers {
        toml::from_str(include_str!("../../tests/fixtures/answers/example.toml")).unwrap()
    }

    fn packed() -> Packed {
        archive::pack(std::path::Path::new("tests/fixtures/paper")).unwrap()
    }

    async fn route(server: &MockServer, verb: &str, route: &str, status: u16, body: Option<Value>) {
        let reply = match body {
            Some(body) => ResponseTemplate::new(status).set_body_json(body),
            None => ResponseTemplate::new(status),
        };
        Mock::given(method(verb))
            .and(path(format!("/api/cli/v1/{route}")))
            .and(header("authorization", format!("Bearer {TOKEN}")))
            .and(header(
                "user-agent",
                concat!("valency-cli/", env!("CARGO_PKG_VERSION")),
            ))
            .respond_with(reply)
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn every_route_sends_its_method_path_token_and_user_agent() {
        let server = MockServer::start().await;
        let hub = hub(&server);
        let s = SUBMISSION;
        route(&server, "GET", "whoami", 200, Some(example("WhoAmIV1"))).await;
        route(
            &server,
            "GET",
            "reference",
            200,
            Some(example("ReferenceV1")),
        )
        .await;
        route(
            &server,
            "POST",
            "authors/draft",
            200,
            Some(example("DraftV1")),
        )
        .await;
        route(&server, "POST", "check", 204, None).await;
        route(
            &server,
            "POST",
            "submissions",
            201,
            Some(example("CreatedV1")),
        )
        .await;
        route(
            &server,
            "GET",
            &format!("submissions/{s}"),
            200,
            Some(example("SubmissionStatusV1")),
        )
        .await;
        route(
            &server,
            "GET",
            &format!("submissions/{s}/metadata"),
            200,
            Some(example("MetadataReadV1")),
        )
        .await;
        route(&server, "PATCH", &format!("submissions/{s}"), 204, None).await;
        route(
            &server,
            "POST",
            &format!("submissions/{s}/finalize"),
            200,
            Some(example("SubmissionStatusV1")),
        )
        .await;
        route(&server, "DELETE", &format!("submissions/{s}"), 204, None).await;
        route(
            &server,
            "GET",
            &format!("works/{WORK}"),
            200,
            Some(example("WorkV1")),
        )
        .await;

        let whoami = hub.whoami().await.unwrap();
        let reference = hub.reference().await.unwrap();
        let draft = hub.draft_authors(&[]).await.unwrap();
        hub.check(&answers(), None).await.unwrap();
        let created = hub.create_submission(&packed(), None, None).await.unwrap();
        let status = hub.submission(s).await.unwrap();
        let (metadata, etag) = hub.metadata(s).await.unwrap();
        hub.save_metadata(s, &metadata, &etag).await.unwrap();
        hub.finalize(s, &answers()).await.unwrap();
        hub.discard(s).await.unwrap();
        let work = hub.work(WORK).await.unwrap();

        assert!(whoami.can_submit);
        assert!(!reference.licenses.is_empty());
        assert!(!draft.authors.is_empty());
        assert!(created.upload.fields.contains_key("key"), "{created:?}");
        assert_eq!(status.state, SubmissionState::Finalized);
        assert_eq!(metadata.title(), "Ocean heat uptake since 2005");
        assert!(!work.removed);
    }

    #[tokio::test]
    async fn request_bodies_take_the_contracts_shape() {
        let server = MockServer::start().await;
        let hub = hub(&server);
        let packed = packed();
        let entry = &packed.manifest[0];
        Mock::given(path("/api/cli/v1/check"))
            .and(body_partial_json(json!({
                "target": WORK.0,
                "answers": {
                    "schema_version": 1,
                    "license": "CC-BY-4.0",
                    "attested": true,
                    "ai": { "kind": "none" },
                    "ancillary": { "answer": "no" },
                    "authors": [
                        { "kind": "person", "given_names": "Ada", "me": true,
                          "orcid": "0000-0002-1825-0097",
                          "affiliations": [{ "name": "University of London", "country": "GB" }] },
                        { "kind": "person", "given_names": "Charles", "email": "cb@example.org" },
                        { "kind": "organization", "organization": "O_7f3k2m9q" },
                    ],
                },
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/submissions"))
            .and(body_partial_json(json!({ "file": {
                "size": packed.bytes.len(),
                "sha256": packed.sha256.to_string(),
                "manifest": [{ "path": entry.path, "size": entry.size, "sha256": entry.sha256.to_string() }],
            }})))
            .respond_with(ResponseTemplate::new(201).set_body_json(example("CreatedV1")))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(header("if-match", "\"e1\""))
            .and(body_partial_json(json!({ "metadata": {
                "title": "Parsed title", "license": "CC-BY-4.0", "keywords": ["ocean heat", "argo floats"],
                "fields": { "primary": "oceanography" },
            }})))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/finalize"
        )))
        .and(body_partial_json(json!({
            "ai": { "kind": "none" },
            "ancillary": { "answer": "no" },
            "attestation": { "basis": "author" },
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("SubmissionStatusV1")))
        .expect(1)
        .mount(&server)
        .await;

        hub.check(&answers(), Some(WORK)).await.unwrap();
        hub.create_submission(&packed, None, None).await.unwrap();
        let (metadata, etag) = fake::metadata("Parsed title");
        hub.save_metadata(SUBMISSION, &metadata.with_answers(&answers()), &etag)
            .await
            .unwrap();
        hub.finalize(SUBMISSION, &answers()).await.unwrap();
    }

    #[tokio::test]
    async fn the_review_choice_is_a_put_of_two_answers_and_reads_hubs_receipt() {
        use crate::answers::ReviewChoice;
        for (choice, review, doi) in [
            (ReviewChoice::ReviewAndDoi, true, true),
            (ReviewChoice::ReviewOnly, true, false),
            (ReviewChoice::Neither, false, false),
        ] {
            let server = MockServer::start().await;
            let request = "4e7c1a2b-3d4e-4f5a-8b6c-7d8e9f0a1b2c";
            Mock::given(method("PUT"))
                .and(path(format!(
                    "/api/cli/v1/submissions/{SUBMISSION}/review-choice"
                )))
                .and(header("authorization", format!("Bearer {TOKEN}")))
                .and(body_json(json!({ "review": review, "doi": doi })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "review": review, "doi": doi, "review_request_id": request,
                })))
                .expect(1)
                .mount(&server)
                .await;

            let receipt = hub(&server)
                .save_review_choice(SUBMISSION, choice)
                .await
                .unwrap();

            assert_eq!(
                receipt,
                ReviewReceipt {
                    review_requested: review,
                    doi_requested: doi,
                    review_request_id: Some(request.parse().unwrap()),
                },
                "{choice:?}"
            );
        }
    }

    #[tokio::test]
    async fn a_review_upload_answers_for_the_files_it_was_sent() {
        let server = MockServer::start().await;
        let opened = ReviewUpload::from(
            serde_json::from_value::<wire::ReviewUploadV1>(example("ReviewUploadV1")).unwrap(),
        );
        let open = format!("collections/{}/review-uploads", opened.collection);
        route(&server, "POST", &open, 201, Some(example("ReviewUploadV1"))).await;
        Mock::given(path(format!(
            "/api/cli/v1/review-uploads/{}/reviews",
            opened.id
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewFilesResultV1")))
        .mount(&server)
        .await;
        let hub = hub(&server);
        let batch = |name| {
            let mut batch = ReviewFileBatch::new();
            assert!(batch.add(name, "{}"));
            batch
        };

        let upload = hub.open_review_upload(opened.collection).await.unwrap();
        let outcomes = hub.add_review_files(upload.id, &batch("review.json")).await;
        let other = hub.add_review_files(upload.id, &batch("other.json")).await;

        assert_eq!(upload, opened);
        assert!(
            matches!(&outcomes.unwrap()[..], [ReviewFileOutcome::Stored(_)]),
            "one outcome for the one file"
        );
        assert_eq!(other.unwrap_err().code(), "hub_response_invalid");
    }

    #[tokio::test]
    async fn the_weekly_review_limit_keeps_hubs_next_review_at() {
        let server = MockServer::start().await;
        let body = json!({ "error": {
            "code": "review_limit_reached",
            "message": "The weekly limit on Valency reviews is reached.",
            "next_review_at": "2026-12-14T09:30:00Z",
        }});
        route(
            &server,
            "PUT",
            &format!("submissions/{SUBMISSION}/review-choice"),
            422,
            Some(body),
        )
        .await;

        let err = hub(&server)
            .save_review_choice(SUBMISSION, crate::answers::ReviewChoice::ReviewAndDoi)
            .await
            .unwrap_err();

        let HubError::Api(api) = &err else {
            panic!("{err:?}");
        };
        assert_eq!(api.code, "review_limit_reached");
        assert_eq!(
            api.next_review_at,
            Some("2026-12-14T09:30:00Z".parse().unwrap())
        );
    }

    #[tokio::test]
    async fn the_review_choice_stays_out_of_every_other_body() {
        let server = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(200).set_body_json(example("SubmissionStatusV1")))
            .mount(&server)
            .await;
        let hub = hub(&server);
        let mut answers = answers();
        answers.review_choice = Some(crate::answers::ReviewChoice::ReviewAndDoi);

        hub.check(&answers, Some(WORK)).await.unwrap();
        let (metadata, etag) = fake::metadata("Parsed title");
        hub.save_metadata(SUBMISSION, &metadata.with_answers(&answers), &etag)
            .await
            .unwrap();
        hub.finalize(SUBMISSION, &answers).await.unwrap();

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 3);
        for request in requests {
            let body = String::from_utf8(request.body).unwrap();
            assert!(!body.contains("review"), "{}: {body}", request.url.path());
        }
    }

    #[tokio::test]
    async fn an_error_keeps_hubs_code_details_and_body() {
        let server = MockServer::start().await;
        let body = example("ErrorV1");
        route(&server, "POST", "check", 422, Some(body.clone())).await;

        let err = hub(&server).check(&answers(), None).await.unwrap_err();

        let HubError::Api(api) = &err else {
            panic!("{err:?}");
        };
        assert_eq!((api.status, api.code.as_str()), (422, "answers_invalid"));
        assert_eq!(api.errors[0].path, "authors[1].email");
        let mut with_next = body.clone();
        err.next()
            .add_to(with_next["error"].as_object_mut().unwrap());
        assert_eq!(err.json(), with_next);
        assert_eq!(err.json()["error"]["who"], "researcher");
        assert_eq!(
            err.to_string(),
            "Some answers need fixing. Each error names the field (answers_invalid).\n  \
             authors[1].email: Co-authors need an email (missing)."
        );
    }

    #[tokio::test]
    async fn a_refused_token_names_the_variable_to_fix() {
        let server = MockServer::start().await;
        let body = json!({ "error": { "code": "cli_token_invalid", "message": "This token is not valid." } });
        route(&server, "GET", "reference", 401, Some(body.clone())).await;

        let err = hub(&server).reference().await.unwrap_err();

        assert!(matches!(err, HubError::Unauthorized(_)), "{err:?}");
        assert_eq!(err.next().who, crate::next::Who::Researcher);
        assert_eq!(
            err.to_string(),
            "Hub didn't accept VALENCY_TOKEN (cli_token_invalid)."
        );
        assert_eq!(err.json()["error"]["message"], err.to_string());
        assert_eq!(err.json()["error"]["code"], "cli_token_invalid");
        assert_eq!(err.json()["error"]["who"], "researcher");
    }

    #[test]
    fn the_hint_is_hubs_and_shows_no_more_of_the_token() {
        let token = Token::parse(Some(TOKEN.into())).unwrap();
        assert_eq!(token.hint().as_deref(), Some("tok_AbCd…Qex8"));
        for short in ["tok_short", "tok_AbCdQex8", "tok_AbCdEfGhIjKlMnOpQe8"] {
            assert_eq!(Token::parse(Some(short.into())).unwrap().hint(), None);
        }
    }

    #[tokio::test]
    async fn a_token_without_the_permission_is_named_by_its_hint() {
        let server = MockServer::start().await;
        let body = json!({ "error": {
            "code": "token_permission", "message": "This token can't submit papers." } });
        route(&server, "GET", "reference", 403, Some(body.clone())).await;

        let err = hub(&server).reference().await.unwrap_err();

        assert_eq!(
            err.to_string(),
            "VALENCY_TOKEN (tok_AbCd…Qex8) can't do that (token_permission)."
        );
        // The JSON stays Hub's body, with the next step.
        let mut expected = body;
        err.next()
            .add_to(expected["error"].as_object_mut().unwrap());
        assert_eq!(err.json(), expected);
    }

    #[tokio::test]
    async fn an_old_cli_is_told_how_to_update() {
        let server = MockServer::start().await;
        let body = json!({ "error": {
            "code": "cli_upgrade_required", "message": "Too old.", "min_version": "0.2.0" } });
        route(&server, "GET", "whoami", 426, Some(body)).await;

        let err = hub(&server).whoami().await.unwrap_err();

        assert!(matches!(err, HubError::UpgradeRequired(_)), "{err:?}");
        assert_eq!(err.code(), "cli_upgrade_required");
        assert_eq!(
            err.to_string(),
            "This CLI is too old for Hub, which needs 0.2.0 or later (cli_upgrade_required)."
        );
        assert!(
            err.next()
                .step
                .starts_with("Update valency with valency upgrade."),
            "{}",
            err.next().step
        );
    }

    #[tokio::test]
    async fn an_answer_without_the_envelope_is_unexpected() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/whoami"))
            .respond_with(ResponseTemplate::new(502).set_body_string("<html>Bad gateway</html>"))
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/reference"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "licenses": [] })))
            .mount(&server)
            .await;
        let hub = hub(&server);

        let gateway = hub.whoami().await.unwrap_err();
        let garbled = hub.reference().await.unwrap_err();

        assert_eq!(gateway.code(), "hub_response_invalid");
        assert!(gateway.to_string().contains("HTTP 502"), "{gateway}");
        assert!(
            gateway.to_string().contains("<html>Bad gateway</html>"),
            "{gateway}"
        );
        assert!(garbled.to_string().contains("missing field"), "{garbled}");
        assert!(gateway.next().retry, "a gateway page is waited out");
        assert!(!garbled.next().retry);
    }

    #[tokio::test]
    async fn no_answer_is_a_network_error() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let closed = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let hub = Hub::new(&closed, Token::parse(Some(TOKEN.into())).unwrap()).unwrap();

        let err = hub.whoami().await.unwrap_err();

        assert_eq!(err.code(), "hub_unreachable");
        assert!(err.to_string().starts_with("Couldn't reach Hub: "), "{err}");
    }

    struct Capture(std::sync::mpsc::Sender<Request>);

    impl Respond for Capture {
        fn respond(&self, request: &Request) -> ResponseTemplate {
            self.0.send(request.clone()).unwrap();
            ResponseTemplate::new(204)
        }
    }

    #[tokio::test]
    async fn the_upload_is_a_sized_form_with_the_file_last_and_no_token() {
        let server = MockServer::start().await;
        let (sender, received) = std::sync::mpsc::channel();
        Mock::given(method("POST"))
            .and(path("/bucket"))
            .respond_with(Capture(sender))
            .mount(&server)
            .await;
        let mut post = fake::created().upload;
        post.url = format!("{}/bucket", server.uri());
        post.fields.insert("policy".into(), "cG9saWN5".into());
        let packed = packed();

        hub(&server).upload(&post, &packed).await.unwrap();

        let request = received.recv().unwrap();
        let length: usize = request.headers["content-length"]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(length, request.body.len());
        assert!(!request.headers.contains_key("authorization"));
        let body = &request.body;
        let at = |needle: &str| {
            body.windows(needle.len())
                .position(|w| w == needle.as_bytes())
                .unwrap_or_else(|| panic!("no {needle} in the form"))
        };
        let file = at("name=\"file\"");
        assert!(at("name=\"key\"") < file && at("name=\"policy\"") < file);
        let archive_at = body
            .windows(packed.bytes.len())
            .position(|w| w == packed.bytes.as_slice())
            .expect("the archive bytes, unchanged");
        assert!(archive_at > file);
    }

    #[tokio::test]
    async fn storage_refusing_the_upload_says_why() {
        let server = MockServer::start().await;
        Mock::given(path("/bucket"))
            .respond_with(ResponseTemplate::new(403).set_body_string(
                "<Error><Code>AccessDenied</Code><Message>Policy expired</Message></Error>",
            ))
            .mount(&server)
            .await;
        let mut post = fake::created().upload;
        post.url = format!("{}/bucket", server.uri());

        let err = hub(&server).upload(&post, &packed()).await.unwrap_err();

        assert!(
            matches!(err, UploadError::Rejected { status: 403, .. }),
            "{err:?}"
        );
        assert!(err.to_string().contains("Policy expired"), "{err}");
    }

    #[tokio::test]
    async fn a_redirect_to_plain_http_is_not_followed() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/check"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", "http://hub.valency.invalid/check"),
            )
            .mount(&server)
            .await;

        let err = hub(&server).check(&answers(), None).await.unwrap_err();

        assert_eq!(err.code(), "hub_unreachable");
        assert!(
            err.to_string().contains(
                "refused a redirect to http://hub.valency.invalid/check: Hub needs https"
            ),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_redirect_hub_may_take_is_followed_with_the_body() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/check"))
            .respond_with(ResponseTemplate::new(307).insert_header(
                "location",
                format!("{}/api/cli/v1/check-moved", server.uri()),
            ))
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/check-moved"))
            .and(body_partial_json(
                json!({ "answers": { "license": "CC-BY-4.0" } }),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        hub(&server).check(&answers(), None).await.unwrap();
    }

    fn limited(retry_after: Option<&str>) -> ResponseTemplate {
        let reply = ResponseTemplate::new(429).set_body_json(json!({ "error": "rate limited" }));
        match retry_after {
            Some(value) => reply.insert_header("retry-after", value),
            None => reply,
        }
    }

    #[tokio::test]
    async fn the_submission_cap_is_not_retried_and_names_the_wait() {
        let server = MockServer::start().await;
        let body = json!({ "error": {
            "code": "submission_cap_reached",
            "message": "This account has made the most submissions Hub takes in a day.",
            "cap": 1000,
        }});
        Mock::given(path("/api/cli/v1/submissions"))
            .respond_with(
                ResponseTemplate::new(429)
                    .insert_header("retry-after", "18000")
                    .set_body_json(&body),
            )
            .expect(1)
            .mount(&server)
            .await;

        let err = hub(&server)
            .create_submission(&packed(), None, None)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "submission_cap_reached");
        assert!(
            matches!(&err, HubError::Api(api) if api.status == 429),
            "{err:?}"
        );
        assert_eq!(
            err.to_string(),
            "This account has made the most submissions Hub takes in a day \
             (submission_cap_reached). Hub takes 1000 new submissions per account in 24 hours. \
             Submit again in 5 hours."
        );
        let json = err.json();
        assert_eq!(json["error"]["retry_after"], 18000);
        assert_eq!(json["error"]["message"], err.to_string());
        assert_eq!(json["error"]["cap"], 1000);
        assert_eq!(
            (&json["error"]["retry"], &json["error"]["who"]),
            (&false.into(), &"researcher".into())
        );
    }

    #[tokio::test]
    async fn a_cap_with_a_wait_inside_the_retry_budget_is_still_not_retried() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/submissions"))
            .respond_with(ResponseTemplate::new(429).insert_header("retry-after", "1").set_body_json(
                json!({ "error": { "code": "submission_cap_reached", "message": "Cap.", "cap": 1000 } }),
            ))
            .expect(1)
            .mount(&server)
            .await;

        let err = hub(&server)
            .create_submission(&packed(), None, None)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "submission_cap_reached");
        assert!(
            err.to_string().ends_with("Submit again in 1 minute."),
            "{err}"
        );
    }

    #[tokio::test]
    async fn any_other_429_is_still_a_rate_limit_to_wait_out() {
        let server = MockServer::start().await;
        let hubs = json!({ "error": { "code": "newer_than_this_cli", "message": "Slow down." } });
        Mock::given(path("/api/cli/v1/submissions"))
            .respond_with(
                ResponseTemplate::new(429)
                    .set_body_json(&hubs)
                    .insert_header("retry-after", "0"),
            )
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/submissions"))
            .respond_with(limited(Some("0")))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/submissions"))
            .respond_with(ResponseTemplate::new(201).set_body_json(example("CreatedV1")))
            .mount(&server)
            .await;
        let mut hub = hub(&server);
        hub.rate_limit.first_backoff = Duration::from_millis(1);

        hub.create_submission(&packed(), None, None).await.unwrap();

        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_rate_limited_request_is_sent_again_after_retry_after() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/check"))
            .respond_with(limited(Some("0")))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/check"))
            .and(body_partial_json(
                json!({ "answers": { "license": "CC-BY-4.0" } }),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let mut hub = hub(&server);
        hub.rate_limit.first_backoff = Duration::from_millis(1);

        hub.check(&answers(), None).await.unwrap();

        assert_eq!(server.received_requests().await.unwrap().len(), 3);
    }

    #[tokio::test]
    async fn without_retry_after_the_wait_backs_off_until_the_budget_runs_out() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/whoami"))
            .respond_with(limited(None))
            .mount(&server)
            .await;
        let mut hub = hub(&server);
        hub.rate_limit.first_backoff = Duration::from_millis(10);
        hub.rate_limit.budget = Duration::from_millis(110);

        let err = hub.whoami().await.unwrap_err();

        assert!(
            matches!(err, HubError::RateLimited { retry_after: None }),
            "{err:?}"
        );
        assert!(server.received_requests().await.unwrap().len() > 1);
        assert_eq!(err.code(), "rate_limited");
        assert_eq!(
            err.to_string(),
            "Hub is rate limiting requests (rate_limited)."
        );
        assert!(err.next().retry);
    }

    #[tokio::test]
    async fn a_retry_after_of_zero_still_spends_the_budget() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/whoami"))
            .respond_with(limited(Some("0")))
            .mount(&server)
            .await;
        let mut hub = hub(&server);
        hub.rate_limit.first_backoff = Duration::from_millis(10);
        hub.rate_limit.budget = Duration::from_millis(110);

        let err = hub.whoami().await.unwrap_err();

        assert!(matches!(err, HubError::RateLimited { .. }), "{err:?}");
        assert!(server.received_requests().await.unwrap().len() > 1);
    }

    #[tokio::test]
    async fn hubs_own_rate_limited_code_reads_the_same_way() {
        let server = MockServer::start().await;
        let body = json!({ "error": { "code": "rate_limited", "message": "Slow down." } });
        Mock::given(path("/api/cli/v1/reference"))
            .respond_with(
                ResponseTemplate::new(429)
                    .set_body_json(&body)
                    .insert_header("retry-after", "3600"),
            )
            .mount(&server)
            .await;
        Mock::given(path("/api/cli/v1/whoami"))
            .respond_with(ResponseTemplate::new(503).set_body_json(&body))
            .mount(&server)
            .await;
        let mut hub = hub(&server);
        hub.rate_limit.budget = Duration::ZERO;

        for err in [
            hub.reference().await.unwrap_err(),
            hub.whoami().await.unwrap_err(),
        ] {
            assert!(matches!(err, HubError::RateLimited { .. }), "{err:?}");
        }
    }

    #[tokio::test]
    async fn an_error_whose_error_is_a_string_shows_the_string() {
        let server = MockServer::start().await;
        Mock::given(path("/api/cli/v1/whoami"))
            .respond_with(
                ResponseTemplate::new(403).set_body_json(json!({ "error": "forbidden by policy" })),
            )
            .mount(&server)
            .await;

        let err = hub(&server).whoami().await.unwrap_err();

        assert_eq!(err.code(), "hub_response_invalid");
        assert_eq!(
            err.to_string(),
            "Hub answered HTTP 403, and this CLI couldn't read the answer: forbidden by policy"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn the_budget_counts_time_since_the_first_429() {
        let budget = Duration::from_secs(60);
        let first = Instant::now();
        assert!(in_budget(first, Duration::from_secs(60), budget));
        tokio::time::advance(Duration::from_secs(50)).await;
        assert!(in_budget(first, Duration::from_secs(10), budget));
        assert!(!in_budget(first, Duration::from_secs(11), budget));
    }

    #[test]
    fn retry_after_is_seconds_or_an_http_date() {
        let now: jiff::Timestamp = "2026-11-19T12:00:00Z".parse().unwrap();
        let headers = |value: &str| {
            let mut headers = HeaderMap::new();
            headers.insert(RETRY_AFTER, value.parse().unwrap());
            headers
        };

        assert_eq!(
            retry_after(&headers("7"), now),
            Some(Duration::from_secs(7))
        );
        assert_eq!(
            retry_after(&headers("Thu, 19 Nov 2026 12:00:09 GMT"), now),
            Some(Duration::from_secs(9))
        );
        assert_eq!(
            retry_after(&headers("Thu, 19 Nov 2026 11:59:00 GMT"), now),
            Some(Duration::ZERO)
        );
        assert_eq!(retry_after(&headers("soon"), now), None);
        assert_eq!(retry_after(&HeaderMap::new(), now), None);
    }

    #[test]
    fn the_token_comes_from_the_environment_trimmed() {
        assert!(matches!(Token::parse(None), Err(CliError::TokenMissing)));
        assert!(matches!(
            Token::parse(Some("  ".into())),
            Err(CliError::TokenMissing)
        ));
        assert!(matches!(
            Token::parse(Some("tok_a b".into())),
            Err(CliError::TokenMalformed)
        ));
        assert_eq!(Token::parse(Some("tok_ab\n".into())).unwrap().0, "tok_ab");
        assert_eq!(
            format!("{:?}", Token::parse(Some("tok_ab".into())).unwrap()),
            "Token(…)"
        );
    }

    mod reviews {
        use super::*;
        use crate::hub::fake::{REQUEST, RESPONSE, REVIEW, VERSION};
        use wiremock::matchers::query_param;

        fn new_response() -> NewResponse {
            NewResponse {
                id: RESPONSE,
                finding: FindingId::parse("weakness-1").unwrap(),
                stance: ResponseStance::WillAddress,
                body: ResponseBody::parse("We will state it.").unwrap(),
            }
        }

        fn revision() -> ResponseRevision {
            ResponseRevision::parse("q8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k").unwrap()
        }

        const HEADER_REVISION: &str = "-8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k";

        #[tokio::test]
        async fn each_selector_reads_its_route_with_the_view_and_request() {
            let server = MockServer::start().await;
            let mut status = example("ReviewSnapshotV1");
            status["items"] = Value::Null;
            for (route, view) in [
                ("works/W_7h3pd2qa_v2/reviews", "full"),
                (&*format!("work-versions/{VERSION}/reviews"), "status"),
                (&*format!("submissions/{SUBMISSION}/reviews"), "status"),
            ] {
                let body = if view == "full" {
                    example("ReviewSnapshotV1")
                } else {
                    status.clone()
                };
                Mock::given(method("GET"))
                    .and(path(format!("/api/cli/v1/{route}")))
                    .and(query_param("view", view))
                    .and(header("authorization", format!("Bearer {TOKEN}")))
                    .respond_with(ResponseTemplate::new(200).set_body_json(body))
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            let hub = hub(&server);

            let full = hub
                .reviews(
                    &ReviewSelector::Work(WorkKey::parse("W_7h3pd2qa_v2").unwrap()),
                    ReviewReadView::Full,
                    None,
                )
                .await
                .unwrap();
            let by_version = hub
                .reviews(
                    &ReviewSelector::Version(VERSION),
                    ReviewReadView::Status,
                    None,
                )
                .await
                .unwrap();
            hub.reviews(
                &ReviewSelector::Submission(SUBMISSION),
                ReviewReadView::Status,
                None,
            )
            .await
            .unwrap();

            let reviews = full.reviews().unwrap();
            assert_eq!(reviews[0].id, REVIEW);
            assert_eq!(reviews[0].findings[0].id.as_str(), "weakness-1");
            assert_eq!(
                reviews[0].findings[0].severity,
                Some(crate::hub::Severity::Major)
            );
            assert_eq!(
                full.target,
                ReviewTarget::Version {
                    work: crate::hub::fake::EXAMPLE_WORK,
                    version: VERSION,
                    number: None
                }
            );
            assert_eq!(full.lifecycle, ReviewLifecycle::Draft);
            assert_eq!(full.request.as_ref().unwrap().id, REQUEST);
            assert_eq!(by_version.contents, ReviewContents::Headers(vec![REVIEW]));
        }

        #[tokio::test]
        async fn a_request_id_goes_in_the_query() {
            let server = MockServer::start().await;
            Mock::given(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
                .and(query_param("view", "full"))
                .and(query_param("request_id", REQUEST.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewSnapshotV1")))
                .expect(1)
                .mount(&server)
                .await;

            hub(&server)
                .reviews(
                    &ReviewSelector::Version(VERSION),
                    ReviewReadView::Full,
                    Some(REQUEST),
                )
                .await
                .unwrap();
        }

        #[tokio::test]
        async fn a_review_read_is_sent_once_even_when_rate_limited() {
            let server = MockServer::start().await;
            Mock::given(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
                .respond_with(limited(Some("7")))
                .expect(1)
                .mount(&server)
                .await;

            let err = hub(&server)
                .reviews(
                    &ReviewSelector::Version(VERSION),
                    ReviewReadView::Status,
                    None,
                )
                .await
                .unwrap_err();

            assert!(
                matches!(err, HubError::RateLimited { retry_after: Some(d) } if d == Duration::from_secs(7)),
                "{err:?}"
            );
        }

        #[tokio::test]
        async fn an_unreadable_snapshot_names_no_review_text() {
            let server = MockServer::start().await;
            let mut body = example("ReviewSnapshotV1");
            body["items"][0]["findings"][0]["kind"] = json!({ "secret": "unpublished words" });
            body["items"][0]["id"] = json!("not a uuid, unpublished words");
            Mock::given(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
            let mut mismatched = example("ReviewSnapshotV1");
            mismatched["review_ids"] = json!([]);
            Mock::given(path(format!(
                "/api/cli/v1/submissions/{SUBMISSION}/reviews"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(mismatched))
            .mount(&server)
            .await;
            let hub = hub(&server);

            let garbled = hub
                .reviews(
                    &ReviewSelector::Version(VERSION),
                    ReviewReadView::Full,
                    None,
                )
                .await
                .unwrap_err();
            let mismatched = hub
                .reviews(
                    &ReviewSelector::Submission(SUBMISSION),
                    ReviewReadView::Full,
                    None,
                )
                .await
                .unwrap_err();

            assert_eq!(garbled.code(), "hub_response_invalid");
            assert!(!garbled.to_string().contains("unpublished"), "{garbled}");
            assert!(
                mismatched
                    .to_string()
                    .contains("items don't match review_ids"),
                "{mismatched}"
            );
        }

        #[tokio::test]
        async fn a_post_tells_a_new_response_from_a_replay() {
            for (status, created) in [(201, true), (200, false)] {
                let server = MockServer::start().await;
                Mock::given(method("POST"))
                    .and(path(format!(
                        "/api/cli/v1/work-versions/{VERSION}/reviews/{REVIEW}/responses"
                    )))
                    .and(body_json(example("NewReviewResponseV1")))
                    .respond_with(
                        ResponseTemplate::new(status)
                            .insert_header("etag", format!("\"{}\"", revision()))
                            .set_body_json(example("ReviewResponseV1")),
                    )
                    .expect(1)
                    .mount(&server)
                    .await;
                let mut new = new_response();
                new.body =
                    ResponseBody::parse("We will state the variance assumption next to the bound.")
                        .unwrap();

                let posted = hub(&server)
                    .post_review_response(ReviewScope::Version(VERSION), REVIEW, &new)
                    .await
                    .unwrap();

                assert_eq!(posted.created, created);
                assert_eq!(posted.response.id, RESPONSE);
                assert_eq!(posted.response.revision, Some(revision()));
            }
        }

        #[tokio::test]
        async fn the_etag_gives_the_revision_when_the_body_has_none() {
            let server = MockServer::start().await;
            let mut body = example("ReviewResponseV1");
            body["revision"] = Value::Null;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(201)
                        .insert_header("etag", format!("\"{HEADER_REVISION}\""))
                        .set_body_json(body),
                )
                .mount(&server)
                .await;

            let posted = hub(&server)
                .post_review_response(ReviewScope::Submission(SUBMISSION), REVIEW, &new_response())
                .await
                .unwrap();

            assert_eq!(posted.response.revision.unwrap().as_str(), HEADER_REVISION);
            let request = &server.received_requests().await.unwrap()[0];
            assert_eq!(
                request.url.path(),
                format!("/api/cli/v1/submissions/{SUBMISSION}/reviews/{REVIEW}/responses")
            );
        }

        #[tokio::test]
        async fn an_edit_and_a_delete_send_the_revision_as_one_strong_tag() {
            let server = MockServer::start().await;
            let route = format!(
                "/api/cli/v1/work-versions/{VERSION}/reviews/{REVIEW}/responses/{RESPONSE}"
            );
            Mock::given(method("PATCH"))
                .and(path(&route))
                .and(header("if-match", format!("\"{}\"", revision())))
                .and(body_json(json!({ "status": "addressed" })))
                .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewResponseV1")))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path(&route))
                .and(header("if-match", format!("\"{}\"", revision())))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            let hub = hub(&server);
            let patch = ResponsePatch::new(Some(ResponseStance::Addressed), None).unwrap();

            hub.edit_review_response(
                ReviewScope::Version(VERSION),
                REVIEW,
                RESPONSE,
                &revision(),
                &patch,
            )
            .await
            .unwrap();
            hub.delete_review_response(
                ReviewScope::Version(VERSION),
                REVIEW,
                RESPONSE,
                &revision(),
            )
            .await
            .unwrap();
        }

        #[tokio::test]
        async fn the_done_mark_is_a_put_of_the_seen_reviews_or_a_clear() {
            let server = MockServer::start().await;
            let route = format!("/api/cli/v1/work-versions/{VERSION}/review-responses-done");
            Mock::given(method("PUT"))
                .and(path(&route))
                .and(body_json(example("MarkReviewResponsesV1")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(example("ReviewResponsesDoneResultV1")),
                )
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("PUT"))
                .and(path(&route))
                .and(body_json(json!({ "done": false, "review_ids": [] })))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(json!({ "responses_done": null })),
                )
                .expect(1)
                .mount(&server)
                .await;
            let hub = hub(&server);
            let seen = crate::hub::SeenReviews::new([REVIEW]).unwrap();

            let done = hub
                .set_review_responses_done(
                    ReviewScope::Version(VERSION),
                    &CompletionChange::Acknowledge(seen),
                )
                .await
                .unwrap();
            let cleared = hub
                .set_review_responses_done(ReviewScope::Version(VERSION), &CompletionChange::Clear)
                .await
                .unwrap();

            assert_eq!(done.unwrap().done_by, "user-3f9a2c");
            assert_eq!(cleared, None);
        }

        #[tokio::test]
        async fn a_write_answer_that_isnt_its_receipt_is_unreadable() {
            let response_route =
                format!("/api/cli/v1/work-versions/{VERSION}/reviews/{REVIEW}/responses");
            let one_route = format!("{response_route}/{RESPONSE}");
            let done_route = format!("/api/cli/v1/work-versions/{VERSION}/review-responses-done");
            let mut other = example("ReviewResponseV1");
            other["id"] = json!(uuid::Uuid::from_u128(9).to_string());
            let scope = ReviewScope::Version(VERSION);
            let patch = ResponsePatch::new(Some(ResponseStance::Addressed), None).unwrap();
            let seen =
                || CompletionChange::Acknowledge(crate::hub::SeenReviews::new([REVIEW]).unwrap());

            let cases: Vec<(&str, &str, ResponseTemplate)> = vec![
                (
                    "POST",
                    &response_route,
                    ResponseTemplate::new(202).set_body_json(example("ReviewResponseV1")),
                ),
                (
                    "POST",
                    &response_route,
                    ResponseTemplate::new(200).set_body_json(other.clone()),
                ),
                (
                    "PATCH",
                    &one_route,
                    ResponseTemplate::new(200).set_body_json(other.clone()),
                ),
                (
                    "PATCH",
                    &one_route,
                    ResponseTemplate::new(201).set_body_json(example("ReviewResponseV1")),
                ),
                (
                    "DELETE",
                    &one_route,
                    ResponseTemplate::new(200).set_body_string("<html>Sign in</html>"),
                ),
                (
                    "PUT",
                    &done_route,
                    ResponseTemplate::new(200).set_body_json(json!({})),
                ),
                (
                    "PUT",
                    &done_route,
                    ResponseTemplate::new(200)
                        .set_body_json(example("ReviewResponsesDoneResultV1")),
                ),
            ];
            for (i, (verb, route, answer)) in cases.into_iter().enumerate() {
                let server = MockServer::start().await;
                Mock::given(method(verb))
                    .and(path(route))
                    .respond_with(answer)
                    .mount(&server)
                    .await;
                let hub = hub(&server);
                let err = match (verb, i) {
                    ("POST", _) => hub
                        .post_review_response(scope, REVIEW, &new_response())
                        .await
                        .map(drop),
                    ("PATCH", _) => hub
                        .edit_review_response(scope, REVIEW, RESPONSE, &revision(), &patch)
                        .await
                        .map(drop),
                    ("DELETE", _) => {
                        hub.delete_review_response(scope, REVIEW, RESPONSE, &revision())
                            .await
                    }
                    (_, 5) => hub
                        .set_review_responses_done(scope, &seen())
                        .await
                        .map(drop),
                    _ => hub
                        .set_review_responses_done(scope, &CompletionChange::Clear)
                        .await
                        .map(drop),
                }
                .unwrap_err();
                assert_eq!(err.code(), "hub_response_invalid", "case {i}: {err:?}");
            }
        }

        #[tokio::test]
        async fn review_errors_keep_hubs_code_and_their_ids() {
            let server = MockServer::start().await;
            let moved = json!({ "error": {
                "code": "review_target_moved", "message": "The upload was finalized.",
                "work_version_id": VERSION.to_string(),
            }});
            let missing = json!({ "error": {
                "code": "review_finding_not_found", "message": "No such finding.",
                "review_finding_id": "weakness-9",
            }});
            let changed = json!({ "error": {
                "code": "review_response_changed", "message": "It changed.",
            }});
            Mock::given(method("POST"))
                .and(path(format!(
                    "/api/cli/v1/submissions/{SUBMISSION}/reviews/{REVIEW}/responses"
                )))
                .respond_with(ResponseTemplate::new(409).set_body_json(moved))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(format!(
                    "/api/cli/v1/work-versions/{VERSION}/reviews/{REVIEW}/responses"
                )))
                .respond_with(ResponseTemplate::new(422).set_body_json(missing))
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .respond_with(ResponseTemplate::new(409).set_body_json(changed))
                .mount(&server)
                .await;
            let hub = hub(&server);

            let moved = hub
                .post_review_response(ReviewScope::Submission(SUBMISSION), REVIEW, &new_response())
                .await
                .unwrap_err();
            let missing = hub
                .post_review_response(ReviewScope::Version(VERSION), REVIEW, &new_response())
                .await
                .unwrap_err();
            let changed = hub
                .delete_review_response(
                    ReviewScope::Version(VERSION),
                    REVIEW,
                    RESPONSE,
                    &revision(),
                )
                .await
                .unwrap_err();

            let (HubError::Api(moved), HubError::Api(missing)) = (&moved, &missing) else {
                panic!("{moved:?} {missing:?}");
            };
            assert_eq!(moved.work_version_id, Some(VERSION));
            assert_eq!(missing.review_finding_id.as_deref(), Some("weakness-9"));
            assert_eq!(
                missing.question, None,
                "finding_id stays the duplicate question's"
            );
            assert_eq!(changed.code(), "review_response_changed");
        }

        #[tokio::test]
        async fn request_valency_review_rejects_mismatched_target_receipts() {
            let server = MockServer::start().await;
            let other_version = WorkVersionId(Uuid::from_u128(0xdead_beef));
            let other_submission = SubmissionId(Uuid::from_u128(0xfeed_face));

            let mut wrong_version = example("ValencyReviewRequestedV1");
            wrong_version["target"]["work_version_id"] = other_version.to_string().into();
            Mock::given(method("POST"))
                .and(path(format!(
                    "/api/cli/v1/work-versions/{VERSION}/valency-review"
                )))
                .respond_with(ResponseTemplate::new(201).set_body_json(wrong_version))
                .mount(&server)
                .await;

            let mut wrong_submission = example("ValencyReviewRequestedV1");
            wrong_submission["target"] = json!({
                "kind": "upload",
                "lifecycle": "upload",
                "submission_id": other_submission.to_string(),
                "work_id": null,
                "work_version_id": null,
                "version_number": null,
            });
            Mock::given(method("POST"))
                .and(path(format!(
                    "/api/cli/v1/submissions/{SUBMISSION}/valency-review"
                )))
                .respond_with(ResponseTemplate::new(200).set_body_json(wrong_submission))
                .mount(&server)
                .await;

            let hub = hub(&server);
            for scope in [
                ReviewScope::Version(VERSION),
                ReviewScope::Submission(SUBMISSION),
            ] {
                let err = hub.request_valency_review(scope).await.unwrap_err();
                assert!(
                    matches!(err, HubError::Unexpected { ref detail, .. } if detail.contains("another target")),
                    "{scope:?}: {err:?}"
                );
            }
        }

        #[tokio::test]
        async fn request_valency_review_rejects_inconsistent_status_outcome_and_request_presence() {
            let mut missing_request = example("ValencyReviewRequestedV1");
            missing_request["status"] = "existing".into();
            missing_request["request"] = Value::Null;

            let mut awaiting_with_request = example("ValencyReviewRequestedV1");
            awaiting_with_request["status"] = "awaiting_parse".into();

            let mut existing_with_201 = example("ValencyReviewRequestedV1");
            existing_with_201["status"] = "existing".into();

            let requested_with_200 = example("ValencyReviewRequestedV1");

            let mut existing_failed = example("ValencyReviewRequestedV1");
            existing_failed["status"] = "existing".into();
            existing_failed["request"]["status"] = "failed".into();

            let mut existing_cancelled = example("ValencyReviewRequestedV1");
            existing_cancelled["status"] = "existing".into();
            existing_cancelled["request"]["status"] = "cancelled".into();

            let mut closed_version = example("ValencyReviewRequestedV1");
            closed_version["target"]["lifecycle"] = "published".into();

            for (http_status, body, expected_fragment) in [
                (200, missing_request, "must carry a request"),
                (200, awaiting_with_request, "cannot carry a request"),
                (201, existing_with_201, "HTTP status does not match"),
                (200, requested_with_200, "HTTP status does not match"),
                (200, existing_failed, "failed or cancelled"),
                (200, existing_cancelled, "failed or cancelled"),
                (201, closed_version, "closed version"),
            ] {
                let server = MockServer::start().await;
                Mock::given(method("POST"))
                    .and(path(format!(
                        "/api/cli/v1/work-versions/{VERSION}/valency-review"
                    )))
                    .respond_with(ResponseTemplate::new(http_status).set_body_json(body))
                    .mount(&server)
                    .await;
                let err = hub(&server)
                    .request_valency_review(ReviewScope::Version(VERSION))
                    .await
                    .unwrap_err();
                assert!(
                    matches!(err, HubError::Unexpected { ref detail, .. } if detail.contains(expected_fragment)),
                    "{http_status}: {err:?}"
                );
            }
        }
    }

    #[test]
    fn an_api_url_escapes_each_segment() {
        let hub = Hub::new(
            "https://example.test/hub",
            Token::parse(Some(TOKEN.into())).unwrap(),
        )
        .unwrap();
        assert_eq!(
            hub.api_url(&["works", "a/b?c#d", "reviews"]).as_str(),
            "https://example.test/hub/api/cli/v1/works/a%2Fb%3Fc%23d/reviews"
        );
    }

    #[test]
    fn the_hub_url_keeps_its_path_and_takes_https_or_a_local_http() {
        let token = || Token::parse(Some(TOKEN.into())).unwrap();
        let hub = Hub::new("https://example.test/hub", token()).unwrap();
        assert_eq!(
            hub.request(Method::GET, "whoami")
                .build()
                .unwrap()
                .url()
                .as_str(),
            "https://example.test/hub/api/cli/v1/whoami"
        );
        assert!(matches!(
            Hub::new("hub.valency.io", token()),
            Err(CliError::HubUrlInvalid(_))
        ));
        for refused in [
            "ftp://hub.valency.io",
            "http://hub.valency.io",
            "http://10.0.0.5:8000",
        ] {
            assert!(
                matches!(Hub::new(refused, token()), Err(CliError::HubUrlInvalid(_))),
                "{refused}"
            );
        }
        for local in [
            "http://localhost:8000",
            "http://127.0.0.1:18835",
            "http://[::1]:8000",
        ] {
            assert!(Hub::new(local, token()).is_ok(), "{local}");
        }
    }
}
