use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use http::HeaderMap;
use jiff::{SignedDuration, Timestamp};
use serde_json::{Value, json};
use uuid::Uuid;

use super::contract::Contract;
use super::review_uploads::ReviewUploads;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    New,
    Created,
    Uploaded,
    Patched,
    Chosen,
    Finalized,
}

#[derive(Clone)]
pub struct Scenario {
    origin: String,
    pub hold: bool,
    phase: Phase,
    metadata: Value,
    submission: Value,
    work: Value,
    snapshot: Value,
    finding_id: String,
    posts: BTreeMap<String, Value>,
    responses: BTreeMap<String, Value>,
    ids: BTreeMap<String, String>,
    review_uploads: ReviewUploads,
}

impl Scenario {
    pub fn new(contract: &Contract, origin: String, hold: bool) -> Result<Self> {
        let mut metadata = contract.example("MetadataReadV1")?;
        let mut submission = contract.example("SubmissionStatusV1")?;
        let work = contract.example("WorkV1")?;
        let mut snapshot = contract.example("ReviewSnapshotV1")?;

        if let Some(meta_obj) = metadata.get_mut("metadata").and_then(Value::as_object_mut) {
            meta_obj.insert(
                "title".into(),
                json!("Sparse Kernel Estimation of Ocean Heat Uptake"),
            );
            meta_obj.insert(
                "abstract".into(),
                json!(
                    "We bound prediction error for a sparse kernel estimator of ocean heat uptake."
                ),
            );
        }

        let finding = snapshot
            .pointer_mut("/items/0/findings/0")
            .context("ReviewSnapshotV1 example missing items[0].findings[0]")?;
        let finding_id = finding
            .get("id")
            .and_then(Value::as_str)
            .context("finding missing id")?
            .to_owned();
        if let Some(finding_obj) = finding.as_object_mut() {
            finding_obj.insert("responses".into(), json!([]));
        }

        let submission_id = str_field(&submission, "/id")?;
        let work_id = str_field(&work, "/id")?;
        let work_version_id = str_field(&snapshot, "/target/work_version_id")?;
        let request_id = str_field(&snapshot, "/request/id")?;
        let review_id = str_field(&snapshot, "/review_ids/0")?;

        submission["submission_url"] = json!(format!("{origin}/submit/continue/{submission_id}"));
        snapshot["review_url"] = json!(format!("{origin}/works/{work_id}/manage"));

        let mut ids = BTreeMap::new();
        ids.insert("submission_id".into(), submission_id);
        ids.insert("work_id".into(), work_id.clone());
        ids.insert("work_key".into(), work_id);
        ids.insert("work_version_id".into(), work_version_id);
        ids.insert("request_id".into(), request_id);
        ids.insert("review_id".into(), review_id);

        Ok(Self {
            origin,
            hold,
            phase: Phase::New,
            metadata,
            submission,
            work,
            snapshot,
            finding_id,
            posts: BTreeMap::new(),
            responses: BTreeMap::new(),
            ids,
            review_uploads: ReviewUploads::new(contract)?,
        })
    }

    pub fn upload(&mut self) -> Result<()> {
        require(
            self.phase == Phase::Created,
            "expected one upload after creation",
        )?;
        self.phase = Phase::Uploaded;
        Ok(())
    }

    pub fn handle(
        &mut self,
        contract: &Contract,
        method: &str,
        template: &str,
        params: &BTreeMap<String, String>,
        headers: &HeaderMap,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>)> {
        for (name, expected) in &self.ids {
            if let Some(actual) = params.get(name) {
                require(actual == expected, &format!("unknown {name}"))?;
            }
        }

        let route = template.strip_prefix("/api/cli/v1/").unwrap_or(template);
        if route.contains("review-uploads") {
            return self
                .review_uploads
                .handle(method, route, params, headers, body);
        }
        if method == "GET" && route == "whoami" {
            let mut whoami = contract.example("WhoAmIV1")?;
            whoami["hub_origin"] = json!(self.origin);
            return Ok((200, Some(whoami)));
        }
        if method == "GET" && route == "reference" {
            return Ok((200, Some(contract.example("ReferenceV1")?)));
        }
        if method == "POST" && route == "check" {
            let target = body.and_then(|b| b.get("target")).filter(|v| !v.is_null());
            require(target.is_none(), "expected a new paper")?;
            return Ok((204, None));
        }
        if method == "POST" && route == "submissions" {
            let body = body.context("missing submissions body")?;
            let target = body.get("target").filter(|v| !v.is_null());
            require(
                self.phase == Phase::New && target.is_none(),
                "expected one new paper",
            )?;
            let mut created = contract.example("CreatedV1")?;
            let expires_at = Timestamp::now()
                .checked_add(SignedDuration::from_mins(15))
                .context("computing upload expiry")?
                .to_string();
            created["upload"]["url"] = json!(format!("{}/bucket", self.origin));
            created["upload"]["expires_at"] = json!(expires_at);
            self.work["raw_sha256"] = body
                .pointer("/file/sha256")
                .cloned()
                .context("submission body missing file.sha256")?;
            self.phase = Phase::Created;
            return Ok((201, Some(created)));
        }

        if self.phase != Phase::Finalized {
            return self.handle_submit(method, route, headers, body);
        }
        if method == "GET" && route == "submissions/{submission_id}" {
            return Ok((200, Some(self.submission.clone())));
        }
        if method == "GET" && route == "works/{work_id}" {
            return Ok((200, Some(self.work.clone())));
        }
        if method == "GET" && route.ends_with("/reviews") {
            let view = params.get("view").map(String::as_str).unwrap_or("full");
            return Ok((200, Some(self.reviews(view))));
        }
        if method == "POST" && route.ends_with("/valency-review") {
            require(
                params.contains_key("work_version_id"),
                "request on the finalized version",
            )?;
            let snapshot = self.reviews("status");
            return Ok((
                200,
                Some(json!({
                    "status": "existing",
                    "target": snapshot["target"],
                    "request": snapshot["request"],
                    "review_url": snapshot["review_url"],
                })),
            ));
        }

        require(!self.hold, "review still running")?;
        require(
            params.contains_key("work_version_id"),
            "write to the finalized version",
        )?;
        if method == "PUT" && route.ends_with("/review-responses-done") {
            let body = body.context("missing review-responses-done body")?;
            let done = body
                .get("done")
                .and_then(Value::as_bool)
                .context("missing done flag")?;
            let expected = if done {
                self.snapshot["review_ids"].clone()
            } else {
                json!([])
            };
            require(
                body["review_ids"] == expected,
                "unexpected acknowledged reviews",
            )?;
            let mark = if done {
                Some(contract.example("ReviewResponsesDoneV1")?)
            } else {
                None
            };
            self.snapshot["responses_done"] = mark.clone().unwrap_or(Value::Null);
            self.snapshot["responses_pending"] = json!(!done);
            return Ok((200, Some(json!({ "responses_done": mark }))));
        }
        if method == "POST" && route.ends_with("/responses") {
            let body = body.context("missing response body")?;
            return self.post_response(contract, body);
        }
        if matches!(method, "PATCH" | "DELETE")
            && let Some(response_id) = params.get("response_id")
        {
            return self.change_response(method, response_id, headers, body);
        }

        bail!("unsupported {method} {route}")
    }

    fn handle_submit(
        &mut self,
        method: &str,
        route: &str,
        headers: &HeaderMap,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>)> {
        let base = "submissions/{submission_id}";
        if self.phase == Phase::Created && method == "GET" && route == base {
            let mut reply = self.submission.clone();
            reply["status"] = json!("awaiting_upload");
            reply["document"] = Value::Null;
            reply["work_id"] = Value::Null;
            return Ok((200, Some(reply)));
        }
        require(
            matches!(self.phase, Phase::Uploaded | Phase::Patched | Phase::Chosen),
            "upload the paper first",
        )?;
        if method == "GET" && route == base {
            let mut reply = self.submission.clone();
            reply["status"] = json!("ready_to_finalize");
            reply["document"] = Value::Null;
            reply["work_id"] = Value::Null;
            return Ok((200, Some(reply)));
        }
        if method == "GET" && route == format!("{base}/metadata") {
            return Ok((200, Some(self.metadata.clone())));
        }
        if method == "PATCH" && route == base {
            let expected_etag = str_field(&self.metadata, "/etag")?;
            let if_match = header_str(headers, "If-Match");
            require(
                if_match == Some(expected_etag.as_str()),
                "stale metadata etag",
            )?;
            require(self.phase == Phase::Uploaded, "metadata already saved")?;
            let body = body.context("missing metadata patch body")?;
            let meta = body
                .get("metadata")
                .cloned()
                .context("missing metadata field")?;
            if let Some(title) = meta.get("title").cloned() {
                self.work["title"] = title.clone();
                self.snapshot["title"] = title;
            }
            self.metadata["metadata"] = meta;
            self.metadata["etag"] = json!(format!("\"{}\"", Uuid::new_v4().simple()));
            self.phase = Phase::Patched;
            return Ok((204, None));
        }
        if method == "PUT" && route == format!("{base}/review-choice") {
            require(
                self.phase == Phase::Patched,
                "save metadata before review choice",
            )?;
            let body = body.context("missing review-choice body")?;
            require(
                *body == json!({ "review": true, "doi": false }),
                "expected review_only",
            )?;
            self.phase = Phase::Chosen;
            return Ok((
                200,
                Some(json!({
                    "review": true,
                    "doi": false,
                    "review_request_id": Value::Null,
                })),
            ));
        }
        if method == "POST" && route == format!("{base}/finalize") {
            require(
                self.phase == Phase::Chosen,
                "save the review choice before finalizing",
            )?;
            self.phase = Phase::Finalized;
            return Ok((200, Some(self.submission.clone())));
        }
        bail!("unsupported {method} {route}")
    }

    fn reviews(&self, view: &str) -> Value {
        let mut snapshot = self.snapshot.clone();
        if self.hold {
            snapshot["request"]["status"] = json!("running");
            snapshot["request"]["review_id"] = Value::Null;
            snapshot["request"]["finished_at"] = Value::Null;
            snapshot["review_ids"] = json!([]);
            snapshot["items"] = json!([]);
            snapshot["responses_pending"] = json!(false);
        } else {
            let replies: Vec<Value> = self.responses.values().cloned().collect();
            snapshot["items"][0]["findings"][0]["responses"] = Value::Array(replies);
        }
        if view == "status" {
            snapshot["items"] = Value::Null;
        }
        snapshot
    }

    fn post_response(&mut self, contract: &Contract, body: &Value) -> Result<(u16, Option<Value>)> {
        let finding_id = str_field(body, "/finding_id")?;
        require(finding_id == self.finding_id, "unknown finding")?;
        let text = str_field(body, "/body")?;
        require(!text.trim().is_empty(), "empty response")?;
        let key = str_field(body, "/response_id")?;
        if let Some(prev) = self.posts.get(&key) {
            require(prev == body, "response id reused with different content")?;
            let existing = self
                .responses
                .get(&key)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("response already deleted"))?;
            return Ok((200, Some(existing)));
        }

        let mut response = contract.example("ReviewResponseV1")?;
        response["id"] = json!(key);
        response["body"] = json!(text);
        response["status"] = body["status"].clone();
        self.posts.insert(key.clone(), body.clone());
        self.responses.insert(key, response.clone());
        Ok((201, Some(response)))
    }

    fn change_response(
        &mut self,
        method: &str,
        key: &str,
        headers: &HeaderMap,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>)> {
        let response = self
            .responses
            .get(key)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("unknown response"))?;
        let current_rev = str_field(&response, "/revision")?;
        let expected_match = format!("\"{current_rev}\"");
        require(
            header_str(headers, "If-Match") == Some(expected_match.as_str()),
            "stale response revision",
        )?;

        if method == "DELETE" {
            self.responses.remove(key);
            return Ok((204, None));
        }

        let body = body.context("missing edit body")?;
        let patch = body.as_object().context("edit body must be an object")?;
        let mut edited = response.clone();
        let mut changed = false;
        for (k, v) in patch {
            if !v.is_null() {
                edited[k] = v.clone();
                changed = true;
            }
        }
        let body_text = edited.get("body").and_then(Value::as_str).unwrap_or("");
        require(changed && !body_text.trim().is_empty(), "empty edit")?;

        let new_revision = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        edited["revision"] = json!(new_revision);
        edited["updated_at"] = json!(Timestamp::now().to_string());
        self.responses.insert(key.to_owned(), edited.clone());
        Ok((200, Some(edited)))
    }
}

fn require(condition: bool, message: &str) -> Result<()> {
    if !condition {
        bail!("{message}");
    }
    Ok(())
}

fn str_field(value: &Value, pointer: &str) -> Result<String> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("missing string field at {pointer}"))
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}
