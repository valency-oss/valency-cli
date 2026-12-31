use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::ReviewError;
use super::print;
use super::render::when;
use super::report::Hint;
use super::respond::{CtrlC, agreed};
use super::uploads::quoted;
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{CollectionId, HubApi, ReviewUpload, ReviewUploadId};
use crate::next::Who;
use crate::ui::Ui;

const NOTHING_MORE: Hint = Hint {
    step: None,
    retry: false,
    who: Who::Agent,
};

pub async fn list_uploads(
    hub: &impl HubApi,
    collection: CollectionId,
    json: bool,
) -> Result<Exit, CliError> {
    let uploads = hub.review_uploads(collection).await?;
    let name = uploads.first().map(|upload| &upload.collection_name);
    let message = match name {
        Some(name) => format!("Uploads to {}, newest first", quoted(name)),
        None => "This collection has no uploaded reviews.".to_owned(),
    };
    let mut value = Map::new();
    value.insert("status".into(), json!("listed"));
    value.insert("message".into(), json!(message));
    value.insert(
        "collection".into(),
        json!({ "id": collection.to_string(), "name": name }),
    );
    value.insert(
        "uploads".into(),
        uploads
            .iter()
            .map(|upload| {
                json!({
                    "upload_id": upload.id.to_string(),
                    "created_at": upload.created_at,
                    "reviews": upload.review_count,
                    "uploaded_by_you": upload.uploaded_by_you,
                })
            })
            .collect(),
    );
    NOTHING_MORE.add_to(&mut value);
    let text = || {
        let mut lines = vec![message.clone()];
        lines.extend(uploads.iter().map(|upload| {
            let by = if upload.uploaded_by_you {
                "you"
            } else {
                "someone else"
            };
            format!(
                "  {}  {}  {}, by {by}",
                upload.id,
                when(upload.created_at),
                count(upload.review_count)
            )
        }));
        lines
    };
    print(json, text, &Value::Object(value), &message, &NOTHING_MORE);
    Ok(Exit::Ok)
}

pub async fn remove_upload(
    hub: &impl HubApi,
    ui: &impl Ui,
    upload: Uuid,
    yes: bool,
    json: bool,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    let id = ReviewUploadId(upload);
    let upload = ctrl_c
        .before(async { Ok(hub.review_upload(id).await?) })
        .await?;
    if !agreed(ui, &mut ctrl_c, &question(&upload), yes, json).await? {
        return Err(ReviewError::Interrupted.into());
    }
    let reviews = ctrl_c
        .send_or(hub.remove_review_upload(id), |cause, _| {
            ReviewError::RemovalUnconfirmed { upload: id, cause }.into()
        })
        .await?;
    let message = format!(
        "Removed {} from {}.",
        count(reviews),
        quoted(&upload.collection_name)
    );
    let mut value = Map::new();
    value.insert("status".into(), json!("removed"));
    value.insert("message".into(), json!(message));
    value.insert("upload_id".into(), json!(id.to_string()));
    value.insert(
        "collection".into(),
        json!({ "id": upload.collection.to_string(), "name": upload.collection_name }),
    );
    value.insert("reviews".into(), json!(reviews));
    NOTHING_MORE.add_to(&mut value);
    print(
        json,
        || vec![message.clone()],
        &Value::Object(value),
        &message,
        &NOTHING_MORE,
    );
    Ok(Exit::Ok)
}

fn question(upload: &ReviewUpload) -> String {
    let reviews = count(upload.review_count);
    let collection = quoted(&upload.collection_name);
    if upload.uploaded_by_you {
        format!(
            "This removes the whole upload from {collection}: {reviews}, and any added before you answer. This cannot be undone. Continue?"
        )
    } else {
        format!(
            "This removes a whole upload that someone else made to {collection}: {reviews}, and any added before you answer. This cannot be undone. Continue?"
        )
    }
}

fn count(reviews: i64) -> String {
    format!("{reviews} review{}", if reviews == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::hub::fake::{self, Call, FakeHub};
    use crate::ui::fake::Script;

    #[tokio::test]
    async fn the_answer_at_the_terminal_decides_whether_anything_is_removed() {
        for (answer, by_you, asked) in [
            (
                true,
                true,
                "This removes the whole upload from \"Reading group\": 2 reviews, and any added before you answer. This cannot be undone. Continue?",
            ),
            (
                false,
                false,
                "This removes a whole upload that someone else made to \"Reading group\": 2 reviews, and any added before you answer. This cannot be undone. Continue?",
            ),
        ] {
            let upload = ReviewUpload {
                uploaded_by_you: by_you,
                ..fake::review_upload()
            };
            let id = upload.id;
            let hub = FakeHub::default()
                .review_upload_replies([Ok(upload)])
                .remove_review_upload_replies([Ok(2)]);
            let ui = Script::answering([answer]);

            let exit = remove_upload(&hub, &ui, id.0, false, false, std::future::pending()).await;

            assert_eq!(*ui.asked.borrow(), [asked]);
            assert_eq!(hub.calls().contains(&Call::RemoveReviewUpload(id)), answer);
            assert_eq!(exit.is_ok(), answer, "{exit:?}");
        }
    }

    #[tokio::test]
    async fn ctrl_c_before_the_removal_removes_nothing() {
        let upload = fake::review_upload();
        let id = upload.id;
        let hub = FakeHub::default()
            .review_upload_replies([Ok(upload)])
            .remove_review_upload_replies([Ok(2)]);
        let ui = Script::default();
        let asked = async {
            while hub.calls().is_empty() {
                tokio::task::yield_now().await;
            }
        };

        let err = remove_upload(&hub, &ui, id.0, true, false, asked)
            .await
            .unwrap_err();

        assert_eq!(err.json()["error"]["code"], "interrupted");
        assert!(!hub.calls().contains(&Call::RemoveReviewUpload(id)));
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_during_the_removal_says_it_may_have_landed() {
        let upload = fake::review_upload();
        let id = upload.id;
        let hub = FakeHub::default()
            .review_delay(Duration::from_secs(10))
            .review_upload_replies([Ok(upload)])
            .remove_review_upload_replies([Ok(2)]);
        let ui = Script::default();

        let ctrl_c = tokio::time::sleep(Duration::from_secs(5));
        let err = remove_upload(&hub, &ui, id.0, true, false, ctrl_c)
            .await
            .unwrap_err();

        assert!(hub.calls().contains(&Call::RemoveReviewUpload(id)));
        assert_eq!(Exit::from(&err), Exit::Incomplete);
        let error = &err.json()["error"];
        assert_eq!(error["code"], "review_upload_removal_unconfirmed");
        assert_eq!(error["cause"], "interrupted");
    }
}
