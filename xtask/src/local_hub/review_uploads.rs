use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use http::HeaderMap;
use serde_json::{Value, json};
use uuid::Uuid;

use super::contract::Contract;

pub const NOT_APPROVED_TO_UPLOAD: &str = "Bearer tok_not_approved";

#[derive(Clone)]
pub struct ReviewUploads {
    upload: Value,
    review: Value,
    stored_files_by_upload: BTreeMap<String, Vec<String>>,
}

impl ReviewUploads {
    pub fn new(contract: &Contract) -> Result<Self> {
        Ok(Self {
            upload: contract.example("ReviewUploadV1")?,
            review: contract.example("UploadedReviewV1")?,
            stored_files_by_upload: BTreeMap::new(),
        })
    }

    pub fn handle(
        &mut self,
        method: &str,
        route: &str,
        params: &BTreeMap<String, String>,
        headers: &HeaderMap,
        body: Option<&Value>,
    ) -> Result<(u16, Option<Value>)> {
        if let Some(collection) = params.get("collection_id")
            && self.upload["collection"]["id"] != json!(collection)
        {
            return Ok(refused(
                404,
                "collection_not_found",
                "You have no collection with that id.",
            ));
        }
        let approved = headers
            .get(http::header::AUTHORIZATION)
            .is_none_or(|token| token != NOT_APPROVED_TO_UPLOAD);
        if method == "POST" && !approved {
            return Ok(refused(
                403,
                "review_upload_not_granted",
                "Your account isn't approved to upload reviews. To ask for access, email support@valency.io.",
            ));
        }
        if method == "POST" && route == "collections/{collection_id}/review-uploads" {
            let id = Uuid::new_v4().to_string();
            self.stored_files_by_upload.insert(id.clone(), Vec::new());
            return Ok((201, Some(self.shown(&id))));
        }
        if method == "GET" && route == "collections/{collection_id}/review-uploads" {
            let held = self
                .stored_files_by_upload
                .iter()
                .filter(|(_, files)| !files.is_empty());
            let uploads: Vec<Value> = held.map(|(id, _)| self.shown(id)).collect();
            return Ok((200, Some(json!({ "uploads": uploads }))));
        }
        let id = params.get("upload_id").context("missing upload_id")?;
        if !self.stored_files_by_upload.contains_key(id) {
            return Ok(refused(
                404,
                "review_upload_not_found",
                "There is no upload with that id that you can add to or remove.",
            ));
        }
        if route == "review-uploads/{upload_id}" {
            let upload = self.shown(id);
            if method == "DELETE" {
                self.stored_files_by_upload.remove(id);
                let removed = json!({ "id": id, "reviews": upload["reviews"] });
                return Ok((200, Some(removed)));
            }
            return Ok((200, Some(upload)));
        }
        ensure!(
            method == "POST" && route == "review-uploads/{upload_id}/reviews",
            "unsupported {method} {route}"
        );
        let files = body
            .and_then(|body| body["files"].as_array())
            .context("missing files")?;
        let results: Vec<Value> = files.iter().map(|file| self.add(id, file)).collect();
        Ok((200, Some(json!({ "results": results }))))
    }

    fn add(&mut self, upload: &str, file: &Value) -> Value {
        let content = file["content"].as_str().unwrap_or_default();
        let error = match serde_json::from_str::<Value>(content) {
            Err(_) => Some(json!({
                "code": "invalid_json", "message": "The file isn't valid JSON.", "path": null,
            })),
            Ok(review) if review["findings"].is_null() => Some(json!({
                "code": "invalid_ocrs",
                "message": "Not a valid OCRS 0.9.3 review: 'findings' is a required property",
                "path": "$",
            })),
            Ok(_) => None,
        };
        if let Some(error) = error {
            return json!({ "name": file["name"], "outcome": "refused", "error": error });
        }
        let known = self
            .stored_files_by_upload
            .values()
            .flatten()
            .any(|had| had == content);
        if !known && let Some(stored) = self.stored_files_by_upload.get_mut(upload) {
            stored.push(content.to_owned());
        }
        json!({
            "name": file["name"],
            "outcome": if known { "already_uploaded" } else { "stored" },
            "review": self.review,
        })
    }

    fn shown(&self, id: &str) -> Value {
        let mut upload = self.upload.clone();
        upload["id"] = json!(id);
        upload["reviews"] = json!(self.stored_files_by_upload[id].len());
        upload
    }
}

fn refused(status: u16, code: &str, message: &str) -> (u16, Option<Value>) {
    let error = json!({ "error": { "code": code, "message": message } });
    (status, Some(error))
}
