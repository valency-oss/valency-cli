use std::num::NonZeroU64;

use serde_json::{Map, Value};

use super::byline::{self, AuthorNote, RowIds};
use super::error::FieldError;
use super::wire;
use super::*;
use crate::answers::{
    self, AiUse, Ancillary, AncillaryAnswer, AncillaryRole, AttestedRelation, AttributionLevel,
    Author, IdentifierScheme, MachineContributor, ProofSystem,
};

/// The submission's metadata as Hub sent it. `with_answers` sets only the keys the answers
/// cover, so the PATCH returns everything else as Hub sent it, including fields and enum values
/// newer than this CLI.
#[derive(Debug, Clone)]
pub struct Metadata {
    json: Map<String, Value>,
    title: String,
    authors: Vec<wire::MetadataV1AuthorsItem>,
    authors_read_only: bool,
}

impl Metadata {
    pub(super) fn from_read(mut read: Value) -> serde_json::Result<(Metadata, Etag)> {
        let typed: wire::MetadataReadV1 = serde_json::from_value(read.clone())?;
        let Some(Value::Object(json)) = read.get_mut("metadata").map(Value::take) else {
            unreachable!("MetadataReadV1 parsed, so metadata is an object");
        };
        let metadata = Metadata {
            json,
            title: typed.metadata.title,
            authors: typed.metadata.authors,
            authors_read_only: typed.authors_read_only,
        };
        Ok((metadata, Etag(typed.etag)))
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    /// A list or text the answers leave out keeps Hub's value.
    pub fn with_answers(&self, answers: &Answers) -> Metadata {
        self.overlay(answers, &[])
    }

    /// As `with_answers`, with the name parts from the answers for each author `cleared` marks:
    /// the save after one that cleared them.
    pub fn with_answers_restoring_name_parts(
        &self,
        answers: &Answers,
        cleared: &[bool],
    ) -> Metadata {
        self.overlay(answers, cleared)
    }

    fn overlay(&self, answers: &Answers, restore_parts: &[bool]) -> Metadata {
        let mut out = self.clone();
        let mut set = |key: &str, value: Value| {
            out.json.insert(key.to_owned(), value);
        };
        if let Some(title) = &answers.title {
            set("title", title.as_str().into());
        }
        if let Some(text) = &answers.r#abstract {
            set("abstract", text.as_str().into());
        }
        if !self.authors_read_only {
            let mut rows = byline::pair(&answers.authors, &self.authors);
            for (ids, _) in rows
                .iter_mut()
                .zip(restore_parts)
                .filter(|(_, restore)| **restore)
            {
                if let Some(ids) = ids {
                    ids.unsplit_name = None;
                }
            }
            let authors: Vec<wire::MetadataV1AuthorsItem> = answers
                .authors
                .iter()
                .zip(&rows)
                .map(|(a, ids)| author(a, ids.as_ref()))
                .collect();
            set("authors", to_json(&authors));
        }
        // Hub sends `fields_without_primary` instead of `fields` when it holds secondary
        // fields or topics but no primary. The answers always have a primary, so the PATCH
        // sends `fields`, which wins over `fields_without_primary`, and keeps those lists.
        let mut fields = match (
            self.json.get("fields"),
            self.json.get("fields_without_primary"),
        ) {
            (Some(Value::Object(fields)), _) | (_, Some(Value::Object(fields))) => fields.clone(),
            _ => Map::new(),
        };
        fields.insert("primary".into(), answers.fields.primary.as_str().into());
        for (key, list) in [
            ("secondary", &answers.fields.secondary),
            ("topics", &answers.fields.topics),
        ] {
            if !list.is_empty() {
                fields.insert(key.into(), to_json(list));
            }
        }
        set("fields", Value::Object(fields));
        if !answers.keywords.is_empty() {
            set("keywords", to_json(&answers.keywords));
        }
        set("license", answers.license.0.as_str().into());
        if !answers.related.is_empty() {
            let related: Vec<wire::RelatedV1> = answers.related.iter().map(related).collect();
            set("related", to_json(&related));
        }
        if let Some(notes) = &answers.version_notes {
            set("version_notes", notes.as_str().into());
        }
        if let Some(title) = &answers.title {
            out.title = title.clone();
        }
        out
    }

    pub fn authors_editable(&self) -> bool {
        !self.authors_read_only
    }

    /// For each author, whether saving `answers` makes Hub clear their name parts, so the
    /// answers need saving again over the saved list to keep them.
    pub fn name_parts_cleared_by(&self, answers: &Answers) -> Vec<bool> {
        if self.authors_read_only {
            return Vec::new();
        }
        byline::name_parts_cleared(&answers.authors, &self.authors)
    }

    pub fn author_notes(&self) -> Vec<AuthorNote> {
        byline::notes(&self.authors)
    }

    pub(super) fn patch(&self) -> Value {
        serde_json::json!({ "metadata": self.json })
    }

    #[cfg(test)]
    pub(super) fn json(&self) -> Value {
        Value::Object(self.json.clone())
    }
}

fn to_json(value: &impl serde::Serialize) -> Value {
    serde_json::to_value(value).expect("wire types serialize")
}

pub(super) fn check(answers: &Answers, target: Option<WorkId>) -> Result<wire::CheckV1, HubError> {
    Ok(wire::CheckV1 {
        answers: answers_v1(answers)?,
        target: target.map(|w| w.0),
    })
}

pub(super) fn finalize(answers: &Answers) -> Result<wire::FinalizeV1, HubError> {
    Ok(wire::FinalizeV1 {
        ai: ai(&answers.ai)?,
        ancillary: ancillary(&answers.ancillary),
        attestation: attestation(&answers.authors),
    })
}

pub(super) fn create(
    archive: &Packed,
    target: Option<WorkId>,
    paper: Option<&Choice>,
) -> wire::CreateSubmissionV1 {
    wire::CreateSubmissionV1 {
        declared_format: paper.map(|paper| match paper {
            Choice::Pdf(_) => wire::CreateSubmissionV1DeclaredFormat::Pdf,
            Choice::Tex(_) => wire::CreateSubmissionV1DeclaredFormat::Latex,
        }),
        main_file: match paper {
            Some(Choice::Tex(tex)) => Some(tex.clone()),
            _ => None,
        },
        file: wire::FileV1 {
            size: NonZeroU64::new(archive.bytes.len() as u64)
                .expect("a gzip stream is never empty"),
            sha256: archive.sha256.to_string(),
            manifest: archive
                .manifest
                .iter()
                .map(|entry| wire::ManifestEntryV1 {
                    path: entry.path.clone(),
                    size: entry.size,
                    sha256: entry.sha256.to_string(),
                })
                .collect(),
        },
        target: target.map(|w| w.0),
    }
}

pub(super) fn draft_request(tex: &[TexHead]) -> wire::DraftRequestV1 {
    wire::DraftRequestV1 {
        tex: tex
            .iter()
            .map(|t| wire::TexHeadV1 {
                path: t.path.clone(),
                head: t.head.clone(),
            })
            .collect(),
    }
}

fn answers_v1(answers: &Answers) -> Result<wire::AnswersV1, HubError> {
    Ok(wire::AnswersV1 {
        schema_version: wire::AnswersV1SchemaVersion::try_from(1)
            .expect("the contract's only schema version"),
        license: answers.license.0.clone(),
        related: answers.related.iter().map(related).collect(),
        fields: fields(&answers.fields),
        keywords: answers.keywords.clone(),
        authors: answers.authors.iter().map(|a| author(a, None)).collect(),
        ai: ai(&answers.ai)?,
        ancillary: ancillary(&answers.ancillary),
        version_notes: answers.version_notes.clone(),
        title: answers.title.clone(),
        abstract_: answers.r#abstract.clone(),
        attested: true,
    })
}

/// `relation` has no v1 field; Hub keeps only an attested relation.
fn related(related: &answers::RelatedIdentifier) -> wire::RelatedV1 {
    wire::RelatedV1 {
        scheme: match related.scheme {
            IdentifierScheme::Doi => wire::RelatedV1Scheme::Doi,
            IdentifierScheme::Url => wire::RelatedV1Scheme::Url,
        },
        value: related.value.clone(),
        attested_relation: related.attested_relation.map(|r| match r {
            AttestedRelation::IsVersionOf => wire::RelatedV1AttestedRelation::IsVersionOf,
            AttestedRelation::IsPreprintOf => wire::RelatedV1AttestedRelation::IsPreprintOf,
            AttestedRelation::IsIdenticalTo => wire::RelatedV1AttestedRelation::IsIdenticalTo,
        }),
    }
}

fn fields(fields: &answers::Fields) -> wire::FieldsV1 {
    wire::FieldsV1 {
        primary: fields.primary.clone(),
        secondary: fields.secondary.clone(),
        topics: fields.topics.clone(),
    }
}

fn author<T: From<wire::PersonV1> + From<wire::OrganizationAuthorV1>>(
    author: &Author,
    ids: Option<&RowIds>,
) -> T {
    let ids = ids.cloned().unwrap_or_default();
    match author {
        Author::Person(person) => wire::PersonV1 {
            kind: wire::PersonV1Kind::Person,
            given_names: ids.unsplit_name.as_ref().map_or_else(
                || person.given_names.clone(),
                |name| name.given_names.clone(),
            ),
            family_name: ids.unsplit_name.as_ref().map_or_else(
                || person.family_name.clone(),
                |name| name.family_name.clone(),
            ),
            appears_as: ids
                .unsplit_name
                .as_ref()
                .map_or_else(|| person.appears_as.clone(), |name| name.appears_as.clone()),
            email: person.email.as_ref().map(|e| e.as_str().to_owned()),
            orcid: person.orcid.as_ref().map(|o| o.as_str().to_owned()),
            me: person.submitter,
            affiliations: person
                .affiliations
                .iter()
                .map(|a| wire::AffiliationV1 {
                    name: a.name.clone(),
                    country: a.country.clone(),
                })
                .collect(),
            no_given_name: ids.unsplit_name.is_some(),
            no_printed_name: ids.no_printed_name,
            author_key: ids.author_key,
            review_row_id: ids.review_row_id,
            lineage_id: ids.lineage_id,
            carried: ids.carried,
        }
        .into(),
        Author::Organization { organization } => wire::OrganizationAuthorV1 {
            kind: wire::OrganizationAuthorV1Kind::Organization,
            organization: organization.0.clone(),
            author_key: ids.author_key,
            review_row_id: ids.review_row_id,
            carried: ids.carried,
        }
        .into(),
    }
}

fn ai<T: From<wire::NoAiV1> + From<wire::AiContributorsV1>>(ai: &AiUse) -> Result<T, HubError> {
    let contributors = match ai {
        AiUse::None => {
            return Ok(wire::NoAiV1 {
                kind: wire::NoAiV1Kind::None,
            }
            .into());
        }
        AiUse::Contributors(contributors) => contributors,
    };
    let mut kept = Vec::new();
    let mut sent = Vec::new();
    for (i, contributor) in contributors.iter().enumerate() {
        match contributor {
            MachineContributor::Kept { .. } => kept.push(FieldError {
                path: format!("ai.contributors[{i}].author_id"),
                code: "ai_contributor_kept".to_owned(),
                message: "Hub can't keep an AI contributor by author_id from the CLI yet; \
                          add it again with template_id"
                    .to_owned(),
            }),
            MachineContributor::FromTemplate(t) => sent.push(wire::MachineContributorV1 {
                template_id: t.template_id,
                component_ids: t.component_ids.clone(),
                credit_roles: t.credit_roles.clone(),
                attribution_level: match t.attribution_level {
                    Some(AttributionLevel::Author) => {
                        wire::MachineContributorV1AttributionLevel::Author
                    }
                    Some(AttributionLevel::Collaborator) | None => {
                        wire::MachineContributorV1AttributionLevel::Collaborator
                    }
                },
                display_name: t.display_name.clone(),
            }),
        }
    }
    if !kept.is_empty() {
        return Err(HubError::Unsendable(kept));
    }
    Ok(wire::AiContributorsV1 {
        kind: wire::AiContributorsV1Kind::Contributors,
        contributors: sent,
    }
    .into())
}

fn ancillary<T: From<wire::NoAncillaryV1> + From<wire::AncillaryItemsV1>>(
    ancillary: &Ancillary,
) -> T {
    match ancillary.answer {
        AncillaryAnswer::No => wire::NoAncillaryV1 {
            answer: wire::NoAncillaryV1Answer::No,
        }
        .into(),
        AncillaryAnswer::Yes => wire::AncillaryItemsV1 {
            answer: wire::AncillaryItemsV1Answer::Yes,
            items: ancillary
                .items
                .iter()
                .map(|item| wire::AncillaryItemV1 {
                    role: match item.role {
                        AncillaryRole::FormalProof => wire::AncillaryItemV1Role::FormalProof,
                        AncillaryRole::FormalProofRegistry => {
                            wire::AncillaryItemV1Role::FormalProofRegistry
                        }
                        AncillaryRole::Astra => wire::AncillaryItemV1Role::Astra,
                        AncillaryRole::ProofLink => wire::AncillaryItemV1Role::ProofLink,
                        AncillaryRole::Code => wire::AncillaryItemV1Role::Code,
                        AncillaryRole::Data => wire::AncillaryItemV1Role::Data,
                    },
                    proof_system: item.proof_system.map(|p| match p {
                        ProofSystem::Lean4 => wire::AncillaryItemV1ProofSystem::Lean4,
                        ProofSystem::Bend2 => wire::AncillaryItemV1ProofSystem::Bend2,
                    }),
                    url: item.url.clone(),
                    sha256: item.sha256.clone(),
                })
                .collect(),
        }
        .into(),
    }
}

fn attestation(authors: &[Author]) -> wire::FinalizeV1Attestation {
    let on_byline = authors
        .iter()
        .any(|a| matches!(a, Author::Person(p) if p.submitter));
    let organization = authors.iter().find_map(|a| match a {
        Author::Organization { organization } => Some(organization.0.clone()),
        Author::Person(_) => None,
    });
    let author = || {
        wire::AuthorAttestationV1 {
            basis: wire::AuthorAttestationV1Basis::Author,
        }
        .into()
    };
    match (on_byline, organization) {
        (true, _) => author(),
        (false, Some(organization)) => wire::OrganizationAttestationV1 {
            basis: wire::OrganizationAttestationV1Basis::OrganizationMember,
            organization,
        }
        .into(),
        (false, None) => author(),
    }
}

impl From<wire::WhoAmIv1> for WhoAmI {
    fn from(w: wire::WhoAmIv1) -> Self {
        WhoAmI {
            user: User {
                id: w.user.id,
                email: w.user.email,
                name: w.user.name,
                given_name: w.user.given_name,
                family_name: w.user.family_name,
                orcid: w.user.orcid,
                organizations: w
                    .user
                    .organizations
                    .into_iter()
                    .map(|o| Organization {
                        id: o.id,
                        name: o.name,
                        can_publish: o.can_publish,
                    })
                    .collect(),
            },
            can_submit: w.permissions.submit_papers,
            min_cli_version: w.min_cli_version,
            hub_origin: w.hub_origin,
        }
    }
}

impl From<wire::ReferenceV1> for Reference {
    fn from(w: wire::ReferenceV1) -> Self {
        Reference {
            licenses: w
                .licenses
                .into_iter()
                .map(|l| License {
                    id: l.id,
                    label: l.label,
                    full_name: l.full_name,
                    url: l.url,
                    summary: l.summary,
                })
                .collect(),
            credit_roles: w
                .credit_roles
                .into_iter()
                .map(|r| CreditRole {
                    key: r.key,
                    label: r.label,
                    description: r.description,
                })
                .collect(),
            domains: w
                .domains
                .into_iter()
                .map(|d| Domain {
                    slug: d.slug,
                    label: d.label,
                    fields: d
                        .fields
                        .into_iter()
                        .map(|f| Field {
                            slug: f.slug,
                            label: f.label,
                        })
                        .collect(),
                })
                .collect(),
            topics: w
                .topics
                .into_iter()
                .map(|t| Topic {
                    slug: t.slug,
                    label: t.label,
                    field_slug: t.field,
                })
                .collect(),
            machine_templates: w
                .machine_templates
                .into_iter()
                .map(|t| MachineTemplate {
                    id: t.id,
                    display_name: t.display_name,
                    requires_display_name: t.requires_display_name,
                    components: t
                        .components
                        .into_iter()
                        .map(|c| Component {
                            id: c.id,
                            display_name: c.display_name,
                            component_type: c.component_type,
                            model_name: c.model_name,
                            provider: c.provider,
                        })
                        .collect(),
                })
                .collect(),
        }
    }
}

impl From<wire::DraftV1> for AuthorDraft {
    fn from(w: wire::DraftV1) -> Self {
        AuthorDraft {
            main_file: w.main_file,
            authors: w
                .authors
                .into_iter()
                .map(|a| DraftAuthor {
                    name: a.name,
                    email: a.email,
                    orcid: a.orcid,
                    affiliations: a.affiliations,
                })
                .collect(),
        }
    }
}

impl From<wire::CreatedV1> for Created {
    fn from(w: wire::CreatedV1) -> Self {
        Created {
            id: SubmissionId(w.id),
            upload: PresignedPost {
                url: w.upload.url,
                fields: w.upload.fields.into_iter().collect(),
                expires_at: w.upload.expires_at,
            },
        }
    }
}

impl From<wire::SubmissionStatusV1> for SubmissionStatus {
    fn from(w: wire::SubmissionStatusV1) -> Self {
        use wire::Disposition as D;
        use wire::SubmissionStatusV1Document as Doc;
        SubmissionStatus {
            id: SubmissionId(w.id),
            state: w.status.into(),
            review_url: w.submission_url,
            work: w.work_id.map(WorkId),
            document: w.document.map(|d| match d {
                Doc::Processing => DocumentState::Processing,
                Doc::Ready => DocumentState::Ready,
                Doc::Failed => DocumentState::Failed,
                Doc::Unknown => DocumentState::Unknown,
            }),
            failure: w.failure.map(|f| Failure {
                code: f.code,
                disposition: match f.disposition {
                    D::Retry => Disposition::Retry,
                    D::FixAndResubmit => Disposition::FixAndResubmit,
                    D::Rejected => Disposition::Rejected,
                    D::Unknown => Disposition::Unknown,
                },
            }),
        }
    }
}

impl From<wire::SubmissionStateV1> for SubmissionState {
    fn from(w: wire::SubmissionStateV1) -> Self {
        use wire::SubmissionStateV1 as S;
        match w {
            S::AwaitingUpload => SubmissionState::AwaitingUpload,
            S::Uploaded => SubmissionState::Uploaded,
            S::Processing => SubmissionState::Processing,
            S::ReadyToFinalize => SubmissionState::ReadyToFinalize,
            S::Finalized => SubmissionState::Finalized,
            S::Failed => SubmissionState::Failed,
            S::Unknown => SubmissionState::Unknown,
        }
    }
}

impl TryFrom<wire::WorkV1> for Work {
    type Error = String;

    fn try_from(w: wire::WorkV1) -> Result<Self, String> {
        let raw_sha256 = match w.raw_sha256 {
            Some(hex) => Some(
                Sha256::from_hex(&hex)
                    .ok_or_else(|| format!("raw_sha256 {hex:?} isn't a SHA-256"))?,
            ),
            None => None,
        };
        Ok(Work {
            id: WorkId(w.id),
            title: w.title,
            removed: w.removed,
            raw_sha256,
            open_submission: w.open_submission_id.map(SubmissionId),
        })
    }
}

pub(super) fn question_reply(reply: &QuestionReply) -> wire::IntegrityAnswerV1 {
    use wire::IntegrityAnswerV1Answer as A;
    wire::IntegrityAnswerV1 {
        finding_id: reply.finding,
        answer: match reply.answer {
            QuestionAnswer::NewVersion => A::NewVersion,
            QuestionAnswer::DifferentWork => A::DifferentWork,
            QuestionAnswer::RequestWork => A::RequestWork,
        },
        note: reply.note.clone(),
        author_position: reply.author_position,
    }
}

pub(super) fn review_choice(choice: ReviewChoice) -> wire::ReviewChoiceV1 {
    let (review, doi) = choice.review_and_doi();
    wire::ReviewChoiceV1 { review, doi }
}

impl From<wire::ReviewChoiceSavedV1> for ReviewReceipt {
    fn from(w: wire::ReviewChoiceSavedV1) -> Self {
        ReviewReceipt {
            review_requested: w.review,
            doi_requested: w.doi,
            review_request_id: w.review_request_id,
        }
    }
}

impl From<wire::IntegrityAnsweredV1> for Answered {
    fn from(w: wire::IntegrityAnsweredV1) -> Self {
        Answered {
            requested: w.notice_status == wire::IntegrityAnsweredV1NoticeStatus::WorkRequested,
            version_of: w.version_of.map(WorkId),
            submission: w.submission.into(),
        }
    }
}

impl TryFrom<wire::WorkVersionsV1> for WorkVersions {
    type Error = String;

    fn try_from(w: wire::WorkVersionsV1) -> Result<Self, String> {
        let work = WorkId(w.work_id);
        let versions = w
            .versions
            .into_iter()
            .enumerate()
            .map(|(index, version)| {
                let review = review_snapshot(version.review)
                    .map_err(|detail| format!("versions[{index}].review: {detail}"))?;
                let ReviewTarget::Version {
                    work: target_work,
                    version: id,
                    number,
                } = review.target
                else {
                    return Err(format!("versions[{index}].review has an upload target"));
                };
                if target_work != work {
                    return Err(format!("versions[{index}].review names a different work"));
                }
                Ok(WorkVersion {
                    id,
                    number,
                    created_at: version.created_at,
                    published_at: version.published_at,
                    version_notes: version.version_notes,
                    review,
                })
            })
            .collect::<Result<_, _>>()?;
        Ok(WorkVersions { work, versions })
    }
}

pub(super) fn review_snapshot(w: wire::ReviewSnapshotV1) -> Result<ReviewSnapshot, String> {
    let target = review_target(&w.target)?;
    let ids: Vec<ReviewId> = w.review_ids.iter().copied().map(ReviewId).collect();
    let contents = match w.items {
        None => ReviewContents::Headers(ids),
        Some(items) => {
            let reviews = items
                .into_iter()
                .enumerate()
                .map(|(i, item)| review(item).map_err(|why| format!("items[{i}].{why}")))
                .collect::<Result<Vec<Review>, String>>()?;
            if reviews.iter().map(|r| r.id).ne(ids.iter().copied()) {
                return Err("items don't match review_ids".into());
            }
            ReviewContents::Full(reviews)
        }
    };
    Ok(ReviewSnapshot {
        target,
        lifecycle: review_lifecycle(w.target.lifecycle),
        title: w.title,
        review_url: w.review_url,
        author_team: w.author_team,
        pre_request: ReviewPreparation {
            status: preparation_status(w.pre_request.status),
            requested_at: w.pre_request.requested_at,
        },
        request: w.request.map(ReviewRequest::from),
        contents,
        responses_done: w.responses_done.map(ResponsesDone::from),
        responses_pending: w.responses_pending,
        valency_review: w.valency_review.map(ValencyReviewOffer::from),
    })
}

impl From<wire::ValencyReviewOfferV1> for ValencyReviewOffer {
    fn from(w: wire::ValencyReviewOfferV1) -> Self {
        ValencyReviewOffer {
            again: w.again,
            available: w.available,
            unavailable_reason: w.unavailable_reason,
            next_review_at: w.next_review_at,
        }
    }
}

pub(super) fn requested_review(
    w: wire::ValencyReviewRequestedV1,
) -> Result<RequestedReview, String> {
    use wire::ValencyReviewRequestOutcomeV1 as O;
    let target = review_target(&w.target)?;
    let outcome = match w.status {
        O::Requested => ValencyReviewOutcome::Requested,
        O::Existing => ValencyReviewOutcome::Existing,
        O::AwaitingParse => ValencyReviewOutcome::AwaitingParse,
        O::Unknown => ValencyReviewOutcome::Unknown,
    };
    Ok(RequestedReview {
        outcome,
        target,
        lifecycle: review_lifecycle(w.target.lifecycle),
        request: w.request.map(ReviewRequest::from),
        review_url: w.review_url,
    })
}

fn review_target(w: &wire::ReviewTargetV1) -> Result<ReviewTarget, String> {
    use wire::ReviewTargetKindV1 as K;
    match w.kind {
        K::Upload => w
            .submission_id
            .map(|s| ReviewTarget::Upload(SubmissionId(s)))
            .ok_or_else(|| "an upload target has no submission_id".into()),
        K::Version => match (w.work_id, w.work_version_id) {
            (Some(work), Some(version)) => Ok(ReviewTarget::Version {
                work: WorkId(work),
                version: WorkVersionId(version),
                number: w.version_number,
            }),
            _ => Err("a version target has no work_id or work_version_id".into()),
        },
        K::Unknown => Err("the target's kind is one this CLI doesn't know".into()),
    }
}

fn review_lifecycle(w: wire::ReviewLifecycleV1) -> ReviewLifecycle {
    use wire::ReviewLifecycleV1 as L;
    match w {
        L::Upload => ReviewLifecycle::Upload,
        L::Draft => ReviewLifecycle::Draft,
        L::Published => ReviewLifecycle::Published,
        L::Retracted => ReviewLifecycle::Retracted,
        L::Replaced => ReviewLifecycle::Replaced,
        L::Unknown => ReviewLifecycle::Unknown,
    }
}

fn preparation_status(w: wire::ReviewPreparationStatusV1) -> PreparationStatus {
    use wire::ReviewPreparationStatusV1 as P;
    match w {
        P::None => PreparationStatus::None,
        P::AwaitingUpload => PreparationStatus::AwaitingUpload,
        P::AwaitingParse => PreparationStatus::AwaitingParse,
        P::AwaitingRequest => PreparationStatus::AwaitingRequest,
        P::UploadFailed => PreparationStatus::UploadFailed,
        P::RequestUnavailable => PreparationStatus::RequestUnavailable,
        P::NotVisible => PreparationStatus::NotVisible,
        P::Unknown => PreparationStatus::Unknown,
    }
}

impl From<wire::ReviewRequestV1> for ReviewRequest {
    fn from(w: wire::ReviewRequestV1) -> Self {
        use wire::ReviewFailureKindV1 as F;
        use wire::ReviewRequestStatusV1 as S;
        ReviewRequest {
            id: ReviewRequestId(w.id),
            stage: match w.status {
                S::Requested => RequestStage::Requested,
                S::Sent => RequestStage::Sent,
                S::Running => RequestStage::Running,
                S::Delivering => RequestStage::Delivering,
                S::Done => RequestStage::Done,
                S::Failed => RequestStage::Failed,
                S::Cancelled => RequestStage::Cancelled,
                S::Unknown => RequestStage::Unknown,
            },
            review: w.review_id.map(ReviewId),
            failure: w.failure_kind.map(|f| match f {
                F::Budget => FailureKind::Budget,
                F::Other => FailureKind::Other,
                F::Unknown => FailureKind::Unknown,
            }),
            requested_at: w.requested_at,
            sent_at: w.sent_at,
            finished_at: w.finished_at,
        }
    }
}

fn review(w: wire::ReviewItemV1) -> Result<Review, String> {
    let findings = w
        .findings
        .into_iter()
        .enumerate()
        .map(|(i, f)| finding(f).map_err(|why| format!("findings[{i}].{why}")))
        .collect::<Result<Vec<Finding>, String>>()?;
    Ok(Review {
        id: ReviewId(w.id),
        received_at: w.received_at,
        referees: w
            .referees
            .into_iter()
            .map(|r| Referee {
                referee_type: r.referee_type,
                system: r.system,
                system_version: r.system_version,
                materials: r.materials,
                retrieval_used: r.retrieval_used,
            })
            .collect(),
        work_summary: w.work_summary,
        work_summary_claims: w.work_summary_claims,
        opinion: w.author.map(|o| Opinion {
            opinion_summary: o.opinion_summary,
            stance: o.stance,
            recommendation: o.recommendation,
            revision_requirement: o.revision_requirement,
            rationale: o.rationale,
        }),
        findings,
        unmatched_responses: w
            .unmatched_responses
            .into_iter()
            .map(ReviewResponse::from)
            .collect(),
        accepts_responses: w.accepts_responses,
        viewer_can_respond: w.viewer_can_respond,
    })
}

fn finding(w: wire::ReviewFindingV1) -> Result<Finding, String> {
    use wire::ReviewFindingKindV1 as K;
    Ok(Finding {
        id: FindingId::parse(&w.id).map_err(|why| format!("id: {why}"))?,
        kind: match w.kind {
            K::Strength => FindingKind::Strength,
            K::Weakness => FindingKind::Weakness,
            K::Question => FindingKind::Question,
            K::Change => FindingKind::Change,
            K::Comment => FindingKind::Comment,
            K::Unknown => FindingKind::Unknown,
        },
        title: w.title,
        text: w.text,
        severity: w.severity.as_deref().map(Severity::parse),
        tags: w.tags,
        probability: w.probability,
        evidence: w
            .evidence
            .into_iter()
            .map(|e| Evidence {
                quote: e.quote,
                text_anchor: e.text_anchor,
                section: e.section,
                page: e.page,
                label: e.label,
                figure: e.figure,
                table: e.table,
                equation: e.equation,
            })
            .collect(),
        addresses: w.addresses,
        suggested_edits: w
            .suggested_edits
            .into_iter()
            .map(|e| SuggestedEdit {
                original: e.original,
                replacement: e.replacement,
            })
            .collect(),
        answerable: w.answerable,
        responses: w.responses.into_iter().map(ReviewResponse::from).collect(),
    })
}

impl From<wire::ReviewResponseV1> for ReviewResponse {
    fn from(w: wire::ReviewResponseV1) -> Self {
        use wire::ResponseStanceV1 as S;
        ReviewResponse {
            id: ResponseId(w.id),
            finding_id: w.finding_id,
            stance: match w.status {
                S::Addressed => ReplyStance::Known(ResponseStance::Addressed),
                S::WillAddress => ReplyStance::Known(ResponseStance::WillAddress),
                S::Clarified => ReplyStance::Known(ResponseStance::Clarified),
                S::Disputed => ReplyStance::Known(ResponseStance::Disputed),
                S::Unknown => ReplyStance::Unknown,
            },
            body: w.body,
            author_name: w.author_name,
            created_at: w.created_at,
            updated_at: w.updated_at,
            viewer_can_edit: w.viewer_can_edit,
            revision: w
                .revision
                .filter(|_| w.viewer_can_edit)
                .and_then(|r| ResponseRevision::from_wire(&r)),
        }
    }
}

impl From<wire::ReviewResponsesDoneV1> for ResponsesDone {
    fn from(w: wire::ReviewResponsesDoneV1) -> Self {
        ResponsesDone {
            done_at: w.done_at,
            done_by: w.done_by,
            covers_latest: w.covers_latest,
        }
    }
}

fn stance_in(stance: ResponseStance) -> wire::ResponseStanceInV1 {
    use wire::ResponseStanceInV1 as S;
    match stance {
        ResponseStance::Addressed => S::Addressed,
        ResponseStance::WillAddress => S::WillAddress,
        ResponseStance::Clarified => S::Clarified,
        ResponseStance::Disputed => S::Disputed,
    }
}

pub(super) fn new_response(new: &NewResponse) -> wire::NewReviewResponseV1 {
    wire::NewReviewResponseV1 {
        response_id: new.id.0,
        finding_id: new.finding.as_str().to_owned(),
        status: stance_in(new.stance),
        body: new.body.as_str().to_owned(),
    }
}

pub(super) fn response_patch(patch: &ResponsePatch) -> wire::EditReviewResponseV1 {
    wire::EditReviewResponseV1 {
        status: patch.stance().map(stance_in),
        body: patch.body().map(|b| b.as_str().to_owned()),
    }
}

pub(super) fn completion(change: &CompletionChange) -> wire::MarkReviewResponsesV1 {
    match change {
        CompletionChange::Acknowledge(seen) => wire::MarkReviewResponsesV1 {
            done: true,
            review_ids: seen.ids().iter().map(|id| id.0).collect(),
        },
        CompletionChange::Clear => wire::MarkReviewResponsesV1 {
            done: false,
            review_ids: vec![],
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::answers::{OrgId, TemplateContributor};

    fn answers() -> Answers {
        toml::from_str(include_str!("../../tests/fixtures/answers/example.toml")).unwrap()
    }

    #[test]
    fn the_answers_example_in_inits_help_is_one_hub_takes() {
        let answers: Answers = serde_json::from_str(crate::answers::EXAMPLE).unwrap();
        let wire = check(&answers, None).unwrap();
        assert_eq!(wire.answers.authors.len(), 3);
    }

    fn hub_metadata() -> Metadata {
        let read = json!({
            "metadata": {
                "title": "Parsed title",
                "keywords": ["parsed keyword"],
                "related": [{ "scheme": "arxiv", "value": "2401.00001" }],
                "fields": { "primary": "physics", "secondary": ["chemistry"], "topics": ["ocean-mixing"] },
                "added_by_a_newer_hub": { "kept": true },
                "authors": [{ "kind": "person", "given_names": "Parsed" }],
            },
            "etag": "\"e1\"",
            "authors_read_only": true,
        });
        Metadata::from_read(read).unwrap().0
    }

    #[test]
    fn answers_left_out_keep_hubs_values() {
        let mut answers = answers();
        answers.keywords.clear();
        answers.related.clear();

        let patched = hub_metadata().with_answers(&answers).json();

        assert_eq!(patched["title"], "Parsed title");
        assert_eq!(patched["keywords"], json!(["parsed keyword"]));
        assert_eq!(
            patched["related"],
            json!([{ "scheme": "arxiv", "value": "2401.00001" }])
        );
        assert_eq!(
            patched["fields"],
            json!({ "primary": "oceanography", "secondary": ["chemistry"], "topics": ["ocean-mixing"] })
        );
        assert_eq!(patched["added_by_a_newer_hub"], json!({ "kept": true }));
        assert_eq!(patched["license"], "CC-BY-4.0");
    }

    #[test]
    fn fields_saved_without_a_primary_keep_their_lists() {
        let read = json!({
            "metadata": {
                "title": "Parsed title",
                "authors": [],
                "fields": null,
                "fields_without_primary": { "secondary": ["climatology"], "topics": ["ocean-heat-content"] },
            },
            "etag": "\"e1\"",
            "authors_read_only": false,
        });
        let mut answers = answers();
        answers.fields.secondary.clear();
        answers.fields.topics.clear();

        let patched = Metadata::from_read(read)
            .unwrap()
            .0
            .with_answers(&answers)
            .json();

        assert_eq!(
            patched["fields"],
            json!({ "primary": "oceanography", "secondary": ["climatology"], "topics": ["ocean-heat-content"] })
        );
    }

    #[test]
    fn answers_given_replace_hubs_values_except_read_only_authors() {
        let patched = hub_metadata().with_answers(&answers()).json();

        assert_eq!(patched["keywords"], json!(["ocean heat", "argo floats"]));
        assert_eq!(
            patched["authors"],
            json!([{ "kind": "person", "given_names": "Parsed" }])
        );
    }

    #[test]
    fn a_first_submission_takes_the_byline_and_title_from_the_answers() {
        let read = json!({
            "metadata": { "title": "Parsed title", "authors": [{ "kind": "person", "given_names": "Parsed" }] },
            "etag": "\"e1\"",
            "authors_read_only": false,
        });
        let mut answers = answers();
        answers.title = Some("Ocean heat uptake".into());

        let patched = Metadata::from_read(read).unwrap().0.with_answers(&answers);

        assert_eq!(patched.title(), "Ocean heat uptake");
        let json = patched.json();
        assert_eq!(json["title"], "Ocean heat uptake");
        let authors = json["authors"].as_array().unwrap();
        assert_eq!(authors.len(), 3);
        assert_eq!(authors[0]["given_names"], "Ada");
        assert_eq!(authors[0]["me"], true);
        assert_eq!(authors[1]["email"], "cb@example.org");
        assert_eq!(
            authors[2],
            json!({ "kind": "organization", "organization": "O_7f3k2m9q", "carried": false })
        );
        assert!(authors.iter().all(|a| a.get("author_key").is_none()));
    }

    #[test]
    fn a_new_version_sends_each_held_rows_key_and_ids_back() {
        let read = json!({
            "metadata": { "title": "Parsed title", "authors": [
                { "kind": "person", "given_names": "Ada", "family_name": "Lovelace",
                  "appears_as": "A. Lovelace", "email": "ada@example.edu",
                  "orcid": "0000-0002-1825-0097", "me": true,
                  "affiliations": [{ "name": "University of London", "country": "GB" }],
                  "author_key": "k-ada", "review_row_id": "r-ada", "lineage_id": "l-ada", "carried": true },
                { "kind": "person", "given_names": "Charles", "family_name": "Babbage",
                  "email": "charles@old.example", "author_key": "k-cb", "review_row_id": "r-cb", "carried": true },
                { "kind": "organization", "organization": "O_7f3k2m9q", "author_key": "k-org",
                  "review_row_id": "r-org", "carried": true },
            ] },
            "etag": "\"e1\"",
            "authors_read_only": false,
        });
        let (metadata, _) = Metadata::from_read(read).unwrap();

        assert!(metadata.authors_editable());
        let json = metadata.with_answers(&answers()).json();

        let authors = json["authors"].as_array().unwrap();
        assert_eq!(
            (
                authors[0]["author_key"].as_str(),
                authors[0]["review_row_id"].as_str(),
                authors[0]["lineage_id"].as_str()
            ),
            (Some("k-ada"), Some("r-ada"), Some("l-ada"))
        );
        assert_eq!(authors[0]["carried"], true);
        assert_eq!(authors[1]["author_key"], "k-cb");
        assert_eq!(authors[1]["carried"], false);
        assert_eq!(authors[1]["email"], "cb@example.org");
        assert_eq!(
            authors[2],
            json!({ "kind": "organization", "organization": "O_7f3k2m9q", "author_key": "k-org",
                    "review_row_id": "r-org", "carried": true })
        );
    }

    #[test]
    fn an_empty_printed_name_hub_holds_stays_empty() {
        let read = json!({
            "metadata": { "title": "Parsed title", "authors": [
                { "kind": "person", "given_names": "Charles", "family_name": "Babbage",
                  "email": "cb@example.org", "no_printed_name": true, "author_key": "k-cb", "carried": true,
                  "affiliations": [{ "name": "Analytical Engines Ltd" }] },
            ] },
            "etag": "\"e1\"",
            "authors_read_only": false,
        });
        let mut answers = answers();
        answers
            .authors
            .retain(|a| matches!(a, Author::Person(p) if p.given_names == "Charles"));

        let json = Metadata::from_read(read)
            .unwrap()
            .0
            .with_answers(&answers)
            .json();

        assert_eq!(json["authors"][0]["no_printed_name"], true);
        assert_eq!(json["authors"][0]["carried"], true);
    }

    #[test]
    fn an_unchanged_unsplit_name_keeps_hubs_name_in_the_patch() {
        let read = json!({
            "metadata": { "title": "Parsed title", "authors": [
                { "kind": "person", "given_names": "Charles Babbage", "no_given_name": true,
                  "appears_as": "Charles Babbage", "email": "cb@example.org", "author_key": "k-cb",
                  "carried": true, "affiliations": [{ "name": "Analytical Engines Ltd" }] },
            ] },
            "etag": "\"e1\"",
            "authors_read_only": false,
        });
        let mut answers = answers();
        answers
            .authors
            .retain(|a| matches!(a, Author::Person(p) if p.given_names == "Charles"));

        let row = Metadata::from_read(read)
            .unwrap()
            .0
            .with_answers(&answers)
            .json()["authors"][0]
            .clone();

        assert_eq!(row["given_names"], "Charles Babbage");
        assert_eq!(row["no_given_name"], true);
        assert!(row.get("family_name").is_none(), "{row}");
        assert_eq!(row["carried"], true);
    }

    #[test]
    fn check_sends_no_row_ids() {
        let body =
            serde_json::to_value(check(&answers(), Some(WorkId(Uuid::from_u128(1)))).unwrap())
                .unwrap();

        for author in body["answers"]["authors"].as_array().unwrap() {
            for id in ["author_key", "review_row_id", "lineage_id"] {
                assert!(author.get(id).is_none(), "{author}");
            }
        }
    }

    #[test]
    fn an_upload_expiry_reads_hubs_utc_forms() {
        let created = |expires_at: &str| {
            Created::from(
                serde_json::from_value::<wire::CreatedV1>(json!({
                    "id": Uuid::from_u128(1),
                    "upload": { "url": "https://uploads.example/", "fields": {}, "expires_at": expires_at },
                }))
                .unwrap(),
            )
        };
        let expected: jiff::Timestamp = "2026-12-11T15:15:00Z".parse().unwrap();

        for form in [
            "2026-12-11T15:15:00Z",
            "2026-12-11T15:15:00+00:00",
            "2026-12-11T16:15:00+01:00",
        ] {
            assert_eq!(created(form).upload.expires_at, expected, "{form}");
        }
        assert_eq!(
            created("2026-12-11T15:15:00.123456Z")
                .upload
                .expires_at
                .subsec_microsecond(),
            123_456
        );
    }

    #[test]
    fn an_invalid_finding_id_names_its_field_not_its_text() {
        let mut body = crate::hub::tests::example("ReviewSnapshotV1");
        body["items"][0]["findings"][0]["id"] = json!("unpublished\0words");
        let err = review_snapshot(serde_json::from_value(body).unwrap()).unwrap_err();
        assert!(err.starts_with("items[0].findings[0].id: "), "{err}");
        assert!(!err.contains("unpublished"), "{err}");
    }

    #[test]
    fn a_works_raw_sha256_parses_as_a_sha256() {
        let work = |raw: &str| {
            Work::try_from(
                serde_json::from_value::<wire::WorkV1>(json!({
                    "id": Uuid::from_u128(1), "title": "t", "removed": false, "raw_sha256": raw,
                }))
                .unwrap(),
            )
        };
        let hex = "250c0ee56986a09f41fa374219493674fb8d4cdf8eea6442186b529c176f310d";

        assert_eq!(work(hex).unwrap().raw_sha256.unwrap().to_string(), hex);
        assert_eq!(
            work(&hex.to_uppercase())
                .unwrap()
                .raw_sha256
                .unwrap()
                .to_string(),
            hex
        );
        assert!(work("ab12").is_err());
        assert!(work(&format!("{}zz", &hex[..62])).is_err());
        assert!(work(&format!("{}+f", &hex[..62])).is_err());
    }

    #[test]
    fn a_kept_ai_contributor_has_no_v1_field() {
        let mut answers = answers();
        answers.ai = AiUse::Contributors(vec![
            MachineContributor::FromTemplate(TemplateContributor {
                template_id: Uuid::from_u128(1),
                component_ids: vec![],
                credit_roles: vec!["Software".into()],
                attribution_level: None,
                display_name: None,
            }),
            MachineContributor::Kept {
                author_id: "a1".into(),
                credit_roles: vec!["Software".into()],
            },
        ]);

        let err = finalize(&answers).unwrap_err();
        assert_eq!(err.code(), "answers_invalid");
        let HubError::Unsendable(errors) = err else {
            panic!("a kept contributor was sent");
        };
        assert_eq!(errors[0].path, "ai.contributors[1].author_id");
        assert_eq!(errors[0].code, "ai_contributor_kept");
    }

    #[test]
    fn the_attestation_basis_follows_the_byline() {
        let basis = |answers: &Answers| {
            serde_json::to_value(finalize(answers).unwrap()).unwrap()["attestation"].clone()
        };
        let mut answers = answers();
        assert_eq!(basis(&answers), json!({ "basis": "author" }));

        answers
            .authors
            .retain(|a| !matches!(a, Author::Person(p) if p.submitter));
        assert_eq!(
            basis(&answers),
            json!({ "basis": "organization_member", "organization": "O_7f3k2m9q" })
        );

        answers.authors.retain(|a| !matches!(a, Author::Organization { organization } if *organization == OrgId("O_7f3k2m9q".into())));
        assert_eq!(basis(&answers), json!({ "basis": "author" }));
    }
}
