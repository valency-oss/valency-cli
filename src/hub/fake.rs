//! A Hub in memory for command tests. Each route answers from its own queue of replies, and the
//! last reply repeats, so a test scripts only the replies that change. Requests go through the
//! same mapping as `Hub`'s, so answers Hub's routes can't take fail here too.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::time::Duration;

use serde_json::{Value, json};
use uuid::Uuid;

use super::convert;
use super::*;

pub const SUBMISSION: SubmissionId = SubmissionId(Uuid::from_u128(0x7c1e));
pub const WORK: WorkId = WorkId(Uuid::from_u128(0x0b6f));

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    WhoAmI,
    Reference,
    DraftAuthors(Vec<TexHead>),
    Check(Option<WorkId>),
    Create {
        sha256: String,
        target: Option<WorkId>,
    },
    Submission(SubmissionId),
    Metadata(SubmissionId),
    SaveMetadata {
        id: SubmissionId,
        etag: Etag,
        metadata: Value,
    },
    Finalize(SubmissionId),
    Answer {
        id: SubmissionId,
        reply: QuestionReply,
    },
    ReviewChoice {
        id: SubmissionId,
        choice: ReviewChoice,
    },
    Discard(SubmissionId),
    Work(WorkId),
    Upload {
        url: String,
        bytes: usize,
    },
    Reviews {
        selector: ReviewSelector,
        view: ReviewReadView,
        request: Option<ReviewRequestId>,
    },
    PostResponse {
        scope: ReviewScope,
        review: ReviewId,
        new: NewResponse,
    },
    EditResponse {
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: ResponseRevision,
        patch: ResponsePatch,
    },
    DeleteResponse {
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: ResponseRevision,
    },
    SetDone {
        scope: ReviewScope,
        change: CompletionChange,
    },
    RequestValencyReview {
        scope: ReviewScope,
    },
    OpenReviewUpload(CollectionId),
    AddReviewFiles {
        upload: ReviewUploadId,
        names: Vec<String>,
    },
    ReviewUpload(ReviewUploadId),
    RemoveReviewUpload(ReviewUploadId),
}

type Queue<T, E = HubError> = VecDeque<Result<T, E>>;

macro_rules! routes {
    ($($route:ident / $script:ident: $ty:ty $(, $err:ty)?;)*) => {
        #[derive(Default)]
        struct Replies {
            $($route: Queue<$ty $(, $err)?>,)*
        }

        impl FakeHub {
            $(
                pub fn $script(self, replies: impl IntoIterator<Item = Result<$ty, routes!(@err $($err)?)>>) -> Self {
                    self.replies.borrow_mut().$route.extend(replies);
                    self
                }
            )*
        }
    };
    (@err) => { HubError };
    (@err $err:ty) => { $err };
}

routes! {
    whoami / whoami_replies: WhoAmI;
    reference / reference_replies: Reference;
    draft_authors / draft_authors_replies: AuthorDraft;
    check / check_replies: ();
    create / create_replies: Created;
    submission / submission_replies: SubmissionStatus;
    metadata / metadata_replies: (Metadata, Etag);
    save_metadata / save_metadata_replies: ();
    finalize / finalize_replies: SubmissionStatus;
    answer / answer_replies: Answered;
    review_choice / review_choice_replies: ReviewReceipt;
    discard / discard_replies: ();
    work / work_replies: Work;
    upload / upload_replies: (), UploadError;
    reviews / reviews_replies: ReviewSnapshot;
    post_response / post_response_replies: PostedResponse;
    edit_response / edit_response_replies: ReviewResponse;
    delete_response / delete_response_replies: ();
    set_done / set_done_replies: Option<ResponsesDone>;
    request_valency_review / request_valency_review_replies: RequestedReview;
    open_review_upload / open_review_upload_replies: ReviewUpload;
    add_review_files / add_review_files_replies: Vec<ReviewFileOutcome>;
    review_upload / review_upload_replies: ReviewUpload;
    remove_review_upload / remove_review_upload_replies: i64;
}

#[derive(Default)]
pub struct FakeHub {
    replies: RefCell<Replies>,
    calls: RefCell<Vec<Call>>,
    created: RefCell<Vec<Value>>,
    review_delay: Cell<Duration>,
}

impl FakeHub {
    pub fn review_delay(self, delay: Duration) -> Self {
        self.review_delay.set(delay);
        self
    }

    async fn slow<T>(&self, answer: T) -> T {
        let delay = self.review_delay.get();
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        answer
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.borrow().clone()
    }

    /// Each create's request body, as Hub would get it.
    pub fn created(&self) -> Vec<Value> {
        self.created.borrow().clone()
    }

    fn answer<T: Clone, E: Clone>(
        &self,
        call: Call,
        queue: impl FnOnce(&mut Replies) -> &mut Queue<T, E>,
    ) -> Result<T, E> {
        let route = format!("{call:?}");
        self.calls.borrow_mut().push(call);
        let mut replies = self.replies.borrow_mut();
        let queue = queue(&mut replies);
        match queue.len() {
            0 => panic!("FakeHub: no reply scripted for {route}"),
            1 => queue[0].clone(),
            _ => queue.pop_front().expect("checked the length"),
        }
    }
}

impl HubApi for FakeHub {
    async fn whoami(&self) -> Result<WhoAmI, HubError> {
        self.answer(Call::WhoAmI, |r| &mut r.whoami)
    }

    async fn reference(&self) -> Result<Reference, HubError> {
        self.answer(Call::Reference, |r| &mut r.reference)
    }

    async fn draft_authors(&self, tex: &[TexHead]) -> Result<AuthorDraft, HubError> {
        self.answer(Call::DraftAuthors(tex.to_vec()), |r| &mut r.draft_authors)
    }

    async fn check(&self, answers: &Answers, target: Option<WorkId>) -> Result<(), HubError> {
        convert::check(answers, target)?;
        self.answer(Call::Check(target), |r| &mut r.check)
    }

    async fn create_submission(
        &self,
        archive: &Packed,
        target: Option<WorkId>,
        paper: Option<&Choice>,
    ) -> Result<Created, HubError> {
        let body = convert::create(archive, target, paper);
        self.created
            .borrow_mut()
            .push(serde_json::to_value(&body).expect("the request serializes"));
        let call = Call::Create {
            sha256: body.file.sha256,
            target,
        };
        self.answer(call, |r| &mut r.create)
    }

    async fn submission(&self, id: SubmissionId) -> Result<SubmissionStatus, HubError> {
        self.answer(Call::Submission(id), |r| &mut r.submission)
    }

    async fn metadata(&self, id: SubmissionId) -> Result<(Metadata, Etag), HubError> {
        self.answer(Call::Metadata(id), |r| &mut r.metadata)
    }

    async fn save_metadata(
        &self,
        id: SubmissionId,
        metadata: &Metadata,
        etag: &Etag,
    ) -> Result<(), HubError> {
        let call = Call::SaveMetadata {
            id,
            etag: etag.clone(),
            metadata: metadata.json(),
        };
        self.answer(call, |r| &mut r.save_metadata)
    }

    async fn finalize(
        &self,
        id: SubmissionId,
        answers: &Answers,
    ) -> Result<SubmissionStatus, HubError> {
        convert::finalize(answers)?;
        self.answer(Call::Finalize(id), |r| &mut r.finalize)
    }

    async fn answer_question(
        &self,
        id: SubmissionId,
        answer: &QuestionReply,
    ) -> Result<Answered, HubError> {
        let call = Call::Answer {
            id,
            reply: answer.clone(),
        };
        self.answer(call, |r| &mut r.answer)
    }

    async fn save_review_choice(
        &self,
        id: SubmissionId,
        choice: ReviewChoice,
    ) -> Result<ReviewReceipt, HubError> {
        self.answer(Call::ReviewChoice { id, choice }, |r| &mut r.review_choice)
    }

    async fn discard(&self, id: SubmissionId) -> Result<(), HubError> {
        self.answer(Call::Discard(id), |r| &mut r.discard)
    }

    async fn work(&self, id: WorkId) -> Result<Work, HubError> {
        self.answer(Call::Work(id), |r| &mut r.work)
    }

    async fn upload(&self, to: &PresignedPost, archive: &Packed) -> Result<(), UploadError> {
        let call = Call::Upload {
            url: to.url.clone(),
            bytes: archive.bytes.len(),
        };
        self.answer(call, |r| &mut r.upload)
    }

    async fn reviews(
        &self,
        selector: &ReviewSelector,
        view: ReviewReadView,
        request: Option<ReviewRequestId>,
    ) -> Result<ReviewSnapshot, HubError> {
        let call = Call::Reviews {
            selector: selector.clone(),
            view,
            request,
        };
        let snapshot = self.slow(self.answer(call, |r| &mut r.reviews)).await?;
        Ok(match view {
            ReviewReadView::Full => snapshot,
            ReviewReadView::Status => ReviewSnapshot {
                contents: ReviewContents::Headers(snapshot.review_ids()),
                ..snapshot
            },
        })
    }

    async fn post_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        new: &NewResponse,
    ) -> Result<PostedResponse, HubError> {
        let call = Call::PostResponse {
            scope,
            review,
            new: new.clone(),
        };
        self.slow(self.answer(call, |r| &mut r.post_response)).await
    }

    async fn edit_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
        patch: &ResponsePatch,
    ) -> Result<ReviewResponse, HubError> {
        let call = Call::EditResponse {
            scope,
            review,
            response,
            revision: revision.clone(),
            patch: patch.clone(),
        };
        self.slow(self.answer(call, |r| &mut r.edit_response)).await
    }

    async fn delete_review_response(
        &self,
        scope: ReviewScope,
        review: ReviewId,
        response: ResponseId,
        revision: &ResponseRevision,
    ) -> Result<(), HubError> {
        let call = Call::DeleteResponse {
            scope,
            review,
            response,
            revision: revision.clone(),
        };
        self.slow(self.answer(call, |r| &mut r.delete_response))
            .await
    }

    async fn set_review_responses_done(
        &self,
        scope: ReviewScope,
        change: &CompletionChange,
    ) -> Result<Option<ResponsesDone>, HubError> {
        let call = Call::SetDone {
            scope,
            change: change.clone(),
        };
        self.slow(self.answer(call, |r| &mut r.set_done)).await
    }

    async fn request_valency_review(
        &self,
        scope: ReviewScope,
    ) -> Result<RequestedReview, HubError> {
        let call = Call::RequestValencyReview { scope };
        self.slow(self.answer(call, |r| &mut r.request_valency_review))
            .await
    }

    async fn open_review_upload(&self, collection: CollectionId) -> Result<ReviewUpload, HubError> {
        self.answer(Call::OpenReviewUpload(collection), |r| {
            &mut r.open_review_upload
        })
    }

    async fn add_review_files(
        &self,
        upload: ReviewUploadId,
        batch: &ReviewFileBatch,
    ) -> Result<Vec<ReviewFileOutcome>, HubError> {
        let files = batch.body().files.into_iter();
        let names = files.map(|file| file.name).collect();
        let call = Call::AddReviewFiles { upload, names };
        self.slow(self.answer(call, |r| &mut r.add_review_files))
            .await
    }

    async fn review_uploads(
        &self,
        _collection: CollectionId,
    ) -> Result<Vec<ReviewUpload>, HubError> {
        Ok(vec![review_upload()])
    }

    async fn review_upload(&self, upload: ReviewUploadId) -> Result<ReviewUpload, HubError> {
        self.answer(Call::ReviewUpload(upload), |r| &mut r.review_upload)
    }

    async fn remove_review_upload(&self, upload: ReviewUploadId) -> Result<i64, HubError> {
        let call = Call::RemoveReviewUpload(upload);
        self.slow(self.answer(call, |r| &mut r.remove_review_upload))
            .await
    }
}

pub fn review_snapshot() -> ReviewSnapshot {
    let w = serde_json::from_value(super::tests::example("ReviewSnapshotV1"))
        .expect("the example parses");
    convert::review_snapshot(w).expect("the example is a valid snapshot")
}

pub const VERSION: WorkVersionId =
    WorkVersionId(Uuid::from_u128(0x64cc46fe_4739_47ed_9918_38a08c649407));
pub const REVIEW: ReviewId = ReviewId(Uuid::from_u128(0x53097077_186c_4952_8902_18d94b741c3b));
pub const REQUEST: ReviewRequestId =
    ReviewRequestId(Uuid::from_u128(0x2f1e0d9c_8b7a_4654_9321_0fedcba98765));
pub const EXAMPLE_WORK: WorkId = WorkId(Uuid::from_u128(0x0b6f3c2d_1e4f_4a5b_9c8d_7e6f5a4b3c2d));
pub const RESPONSE: ResponseId =
    ResponseId(Uuid::from_u128(0x8d7c6b5a_4f3e_4d2c_9b1a_0e9f8d7c6b5a));

pub fn review_response() -> ReviewResponse {
    let w: super::wire::ReviewResponseV1 =
        serde_json::from_value(super::tests::example("ReviewResponseV1"))
            .expect("the example parses");
    w.into()
}

pub fn review_upload() -> ReviewUpload {
    let w: super::wire::ReviewUploadV1 =
        serde_json::from_value(super::tests::example("ReviewUploadV1"))
            .expect("the example parses");
    w.into()
}

pub fn api_error(status: u16, code: &str) -> HubError {
    api_error_body(
        status,
        json!({ "error": { "code": code, "message": format!("Hub says {code}.") } }),
    )
}

pub fn api_error_body(status: u16, body: Value) -> HubError {
    HubError::from_response(status, body.to_string().as_bytes(), None)
}

pub fn status(state: SubmissionState) -> SubmissionStatus {
    SubmissionStatus {
        id: SUBMISSION,
        state,
        review_url: format!("https://hub.valency.io/submit/{SUBMISSION}"),
        work: (state == SubmissionState::Finalized).then_some(WORK),
        document: None,
        failure: None,
    }
}

pub fn receipt(choice: ReviewChoice) -> ReviewReceipt {
    let (review_requested, doi_requested) = choice.review_and_doi();
    ReviewReceipt {
        review_requested,
        doi_requested,
        review_request_id: None,
    }
}

pub fn created() -> Created {
    Created {
        id: SUBMISSION,
        upload: PresignedPost {
            url: "https://uploads.example/bucket".into(),
            fields: BTreeMap::from([("key".into(), format!("raw/{SUBMISSION}"))]),
            expires_at: "2026-11-13T12:15:00Z".parse().unwrap(),
        },
    }
}

pub fn metadata(title: &str) -> (Metadata, Etag) {
    let read = json!({
        "metadata": { "title": title, "authors": [] },
        "etag": "\"e1\"",
        "authors_read_only": false,
    });
    Metadata::from_read(read).expect("a valid metadata read")
}

pub fn metadata_with_authors(authors: Value) -> (Metadata, Etag) {
    let read = json!({
        "metadata": { "title": "Parsed title", "authors": authors },
        "etag": "\"e1\"",
        "authors_read_only": false,
    });
    Metadata::from_read(read).expect("a valid metadata read")
}

pub fn work(raw_sha256: Option<Sha256>) -> Work {
    Work {
        id: WORK,
        title: "Ocean heat uptake since 2005".into(),
        removed: false,
        raw_sha256,
        open_submission: None,
    }
}

pub fn whoami(can_submit: bool) -> WhoAmI {
    WhoAmI {
        user: User {
            id: "u1".into(),
            email: "ada@example.edu".into(),
            name: Some("Ada Lovelace".into()),
            given_name: Some("Ada".into()),
            family_name: Some("Lovelace".into()),
            orcid: Some("0000-0002-1825-0097".into()),
            organizations: vec![Organization {
                id: "O_7f3k2m9q".into(),
                name: "Analytical Engines Ltd".into(),
                can_publish: true,
            }],
        },
        can_submit,
        min_cli_version: "0.1.0".into(),
        hub_origin: "https://hub.valency.io".into(),
    }
}

pub fn reference() -> Reference {
    Reference {
        licenses: vec![License {
            id: "CC-BY-4.0".into(),
            label: "CC BY 4.0".into(),
            full_name: "Creative Commons Attribution 4.0 International".into(),
            url: "https://creativecommons.org/licenses/by/4.0/".into(),
            summary: "Anyone may share and adapt this work, as long as they credit you.".into(),
        }],
        credit_roles: vec![CreditRole {
            key: "Software".into(),
            label: "Software".into(),
            description: "Programming, software development.".into(),
        }],
        domains: vec![Domain {
            slug: "physical-sciences".into(),
            label: "Physical Sciences".into(),
            fields: vec![Field {
                slug: "oceanography".into(),
                label: "Oceanography".into(),
            }],
        }],
        topics: vec![Topic {
            slug: "ocean-mixing".into(),
            label: "Ocean mixing".into(),
            field_slug: "oceanography".into(),
        }],
        machine_templates: vec![MachineTemplate {
            id: Uuid::from_u128(0x2b7e),
            display_name: "Claude".into(),
            requires_display_name: false,
            components: vec![Component {
                id: Uuid::from_u128(0x3c8f),
                display_name: "Claude Opus".into(),
                component_type: "model".into(),
                model_name: Some("claude-opus".into()),
                provider: Some("Anthropic".into()),
            }],
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::answers::Answers;
    use crate::archive;

    fn answers() -> Answers {
        toml::from_str(include_str!("../../tests/fixtures/answers/example.toml"))
            .expect("the example answers parse")
    }

    fn packed() -> Packed {
        archive::pack(std::path::Path::new("tests/fixtures/paper")).expect("the fixture packs")
    }

    #[tokio::test]
    async fn a_fresh_submission_runs_from_create_to_finalized() {
        use SubmissionState::*;
        let hub = FakeHub::default()
            .check_replies([Ok(())])
            .create_replies([Ok(created())])
            .upload_replies([Ok(())])
            .submission_replies(
                [AwaitingUpload, Uploaded, Processing, ReadyToFinalize].map(|s| Ok(status(s))),
            )
            .metadata_replies([Ok(metadata("Ocean heat"))])
            .save_metadata_replies([Ok(())])
            .finalize_replies([Ok(status(Finalized))]);
        let (answers, packed) = (answers(), packed());

        hub.check(&answers, None).await.unwrap();
        let created = hub.create_submission(&packed, None, None).await.unwrap();
        hub.upload(&created.upload, &packed).await.unwrap();
        let mut seen = Vec::new();
        loop {
            let s = hub.submission(created.id).await.unwrap().state;
            seen.push(s);
            if s == ReadyToFinalize {
                break;
            }
        }
        let (metadata, etag) = hub.metadata(created.id).await.unwrap();
        hub.save_metadata(created.id, &metadata.with_answers(&answers), &etag)
            .await
            .unwrap();
        let done = hub.finalize(created.id, &answers).await.unwrap();

        assert_eq!(
            seen,
            [AwaitingUpload, Uploaded, Processing, ReadyToFinalize]
        );
        assert_eq!(done.work, Some(WORK));
        let calls = hub.calls();
        assert_eq!(
            calls[1],
            Call::Create {
                sha256: packed.sha256.to_string(),
                target: None
            }
        );
        let Call::SaveMetadata { metadata, etag, .. } = &calls[8] else {
            panic!("{calls:?}");
        };
        assert_eq!(etag, &Etag("\"e1\"".into()));
        assert_eq!(metadata["license"], "CC-BY-4.0");
        assert_eq!(calls.last(), Some(&Call::Finalize(SUBMISSION)));
    }

    #[tokio::test]
    async fn scripts_every_other_row_of_the_submit_state_table() {
        use SubmissionState::*;

        let stale = FakeHub::default()
            .submission_replies([Ok(status(AwaitingUpload))])
            .discard_replies([Ok(())]);
        assert_eq!(
            stale.submission(SUBMISSION).await.unwrap().state,
            AwaitingUpload
        );
        stale.discard(SUBMISSION).await.unwrap();

        for end in [Finalized, Failed, Unknown] {
            let hub = FakeHub::default().submission_replies([Ok(status(end))]);
            assert_eq!(hub.submission(SUBMISSION).await.unwrap().state, end);
        }

        let gone = FakeHub::default().submission_replies([Err(api_error(404, "not_found"))]);
        let Err(HubError::Api(err)) = gone.submission(SUBMISSION).await else {
            panic!("expected not_found");
        };
        assert_eq!(err.code, "not_found");

        let removed = FakeHub::default().work_replies([Ok(Work {
            removed: true,
            ..work(None)
        })]);
        assert!(removed.work(WORK).await.unwrap().removed);

        let sha = packed().sha256;
        let unchanged = FakeHub::default().work_replies([Ok(work(Some(sha)))]);
        assert_eq!(unchanged.work(WORK).await.unwrap().raw_sha256, Some(sha));

        let duplicate = FakeHub::default().create_replies([Err(api_error(409, "duplicate_file"))]);
        let Err(HubError::Api(err)) = duplicate
            .create_submission(&packed(), Some(WORK), None)
            .await
        else {
            panic!("expected duplicate_file");
        };
        assert_eq!(err.code, "duplicate_file");
        assert!(matches!(
            duplicate.calls()[0],
            Call::Create {
                target: Some(WORK),
                ..
            }
        ));

        let raced = FakeHub::default()
            .save_metadata_replies([Err(api_error(409, "wrong_status"))])
            .finalize_replies([Err(api_error(409, "wrong_status"))])
            .submission_replies([Ok(status(Failed))]);
        let (metadata, etag) = metadata("t");
        assert!(
            raced
                .save_metadata(SUBMISSION, &metadata, &etag)
                .await
                .is_err()
        );
        assert!(raced.finalize(SUBMISSION, &answers()).await.is_err());
        assert_eq!(raced.submission(SUBMISSION).await.unwrap().state, Failed);

        let expired = FakeHub::default().upload_replies([Err(UploadError::Rejected {
            status: 403,
            detail: "Policy expired".into(),
        })]);
        assert!(expired.upload(&created().upload, &packed()).await.is_err());
    }

    #[tokio::test]
    async fn init_routes_answer_and_record_what_was_sent() {
        let user = User {
            id: "u1".into(),
            email: "ada@example.edu".into(),
            name: Some("Ada Lovelace".into()),
            given_name: Some("Ada".into()),
            family_name: Some("Lovelace".into()),
            orcid: None,
            organizations: vec![],
        };
        let whoami = WhoAmI {
            user,
            can_submit: false,
            min_cli_version: "0.0.0".into(),
            hub_origin: "https://hub.valency.io".into(),
        };
        let draft = AuthorDraft {
            main_file: Some("main.tex".into()),
            authors: vec![],
        };
        let hub = FakeHub::default()
            .whoami_replies([Ok(whoami.clone())])
            .draft_authors_replies([Ok(draft.clone())]);
        let tex = vec![TexHead {
            path: "main.tex".into(),
            head: "\\author{Ada}".into(),
        }];

        assert_eq!(hub.whoami().await.unwrap(), whoami);
        assert_eq!(hub.draft_authors(&tex).await.unwrap(), draft);
        assert_eq!(hub.calls(), [Call::WhoAmI, Call::DraftAuthors(tex)]);
    }

    #[tokio::test]
    async fn the_last_reply_repeats() {
        let hub = FakeHub::default().submission_replies(
            [SubmissionState::Uploaded, SubmissionState::Processing].map(|s| Ok(status(s))),
        );

        for expected in [
            SubmissionState::Uploaded,
            SubmissionState::Processing,
            SubmissionState::Processing,
        ] {
            assert_eq!(hub.submission(SUBMISSION).await.unwrap().state, expected);
        }
        assert_eq!(hub.calls().len(), 3);
    }

    #[tokio::test]
    #[should_panic(expected = "no reply scripted for WhoAmI")]
    async fn an_unscripted_route_fails_the_test() {
        let _ = FakeHub::default().whoami().await;
    }
}
