use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use super::ReviewError;
use super::print;
use super::render::line;
use super::report::Hint;
use super::respond::CtrlC;
use crate::cli::CliError;
use crate::exit::Exit;
use crate::hub::{
    CollectionId, HubApi, ReviewFileBatch, ReviewFileOutcome, ReviewFileRefusal, ReviewUpload,
    UploadedReview,
};
use crate::next::Who;
use crate::ui::Ui;

const MAX_FILE_BYTES: u64 = 1_000_000;
/// Windows tools often start a UTF-8 file with one, and Hub's JSON parser refuses it.
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();
const CONTINUES: &str = "Hub stores each file once, so it continues where this run stopped.";

pub struct UploadOptions {
    pub paths: Vec<PathBuf>,
    pub collection: CollectionId,
    pub json: bool,
}

pub async fn upload(
    hub: &impl HubApi,
    ui: &impl Ui,
    options: UploadOptions,
    interrupt: impl Future<Output = ()>,
) -> Result<Exit, CliError> {
    let mut ctrl_c = CtrlC::new(interrupt);
    let paths = review_files(&options.paths)?;
    let upload = ctrl_c
        .before(async { Ok(hub.open_review_upload(options.collection).await?) })
        .await?;
    if paths.len() > 1 {
        ui.say(&format!(
            "Uploading {} reviews to {}",
            paths.len(),
            quoted(&upload.collection_name)
        ));
    }
    let mut run = Run {
        files: paths.into_iter().map(|path| (path, None)).collect(),
        upload,
        stop: None,
    };
    run.stop = run.send_all(hub, ui, &mut ctrl_c).await.err();
    ui.done_waiting();

    let (message, hint) = (run.message(), run.hint());
    let value = run.json(&message, &hint);
    print(
        options.json,
        || run.lines(&message),
        &value,
        &message,
        &hint,
    );
    Ok(run.exit())
}

fn review_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, ReviewError> {
    let unreadable = |path: &Path, err: io::Error| {
        ReviewError::InputInvalid(format!("Couldn't read {}: {err}", shown(path)))
    };
    let mut files = Vec::new();
    for path in paths {
        if !fs::metadata(path)
            .map_err(|err| unreadable(path, err))?
            .is_dir()
        {
            files.push(path.clone());
            continue;
        }
        let entries = fs::read_dir(path)
            .and_then(Iterator::collect::<io::Result<Vec<_>>>)
            .map_err(|err| unreadable(path, err))?;
        let mut found: Vec<PathBuf> = entries
            .iter()
            .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
            .map(fs::DirEntry::path)
            .filter(|file| {
                file.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                    && !file.is_dir()
            })
            .collect();
        if found.is_empty() {
            return Err(ReviewError::InputInvalid(format!(
                "{} has no .json files in it",
                shown(path)
            )));
        }
        found.sort();
        files.append(&mut found);
    }
    Ok(files)
}

fn read(path: &Path) -> Result<String, ReviewFileRefusal> {
    let mut raw = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_FILE_BYTES + 1).read_to_end(&mut raw))
        .map_err(|err| refusal("unreadable", format!("Couldn't read it: {err}")))?;
    if raw.len() as u64 > MAX_FILE_BYTES {
        return Err(refusal(
            "too_large",
            "It's over 1,000,000 bytes, the most Hub takes in one review.".into(),
        ));
    }
    let text = raw.strip_prefix(BYTE_ORDER_MARK).unwrap_or(&raw);
    String::from_utf8(text.to_vec()).map_err(|_| refusal("not_utf8", "It isn't UTF-8 text.".into()))
}

fn refusal(code: &str, message: String) -> ReviewFileRefusal {
    ReviewFileRefusal {
        code: code.into(),
        message,
        path: None,
    }
}

struct Run {
    upload: ReviewUpload,
    files: Vec<(PathBuf, Option<ReviewFileOutcome>)>,
    stop: Option<CliError>,
}

#[derive(Default)]
struct Counts {
    stored: usize,
    already_uploaded: usize,
    refused: usize,
    not_confirmed: usize,
}

impl Run {
    async fn send_all(
        &mut self,
        hub: &impl HubApi,
        ui: &impl Ui,
        ctrl_c: &mut CtrlC<'_>,
    ) -> Result<(), CliError> {
        let mut batch = ReviewFileBatch::new();
        let mut members = Vec::new();
        for i in 0..self.files.len() {
            let path = &self.files[i].0;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let content = match read(path) {
                Ok(content) => content,
                Err(refusal) => {
                    self.files[i].1 = Some(ReviewFileOutcome::Refused(refusal));
                    continue;
                }
            };
            if !batch.add(&name, &content) {
                let name = name.into_owned();
                self.send(hub, ui, ctrl_c, &batch, &members).await?;
                batch = ReviewFileBatch::new();
                members.clear();
                if !batch.add(&name, &content) {
                    self.files[i].1 = Some(ReviewFileOutcome::Refused(refusal(
                        "too_large",
                        "It's over what Hub takes in one request, once its control characters \
                         are escaped."
                            .into(),
                    )));
                    continue;
                }
            }
            members.push(i);
        }
        self.send(hub, ui, ctrl_c, &batch, &members).await
    }

    async fn send(
        &mut self,
        hub: &impl HubApi,
        ui: &impl Ui,
        ctrl_c: &mut CtrlC<'_>,
        batch: &ReviewFileBatch,
        members: &[usize],
    ) -> Result<(), CliError> {
        let Some(first) = members.first() else {
            return Ok(());
        };
        let progress = format!("{first} of {} done", self.files.len());
        if *first == 0 {
            ui.activity(&progress);
        } else {
            ui.waiting(&progress);
        }
        let outcomes = ctrl_c
            .before(async { Ok(hub.add_review_files(self.upload.id, batch).await?) })
            .await?;
        for (&i, outcome) in members.iter().zip(outcomes) {
            self.files[i].1 = Some(outcome);
        }
        Ok(())
    }

    fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for (_, outcome) in &self.files {
            *match outcome {
                Some(ReviewFileOutcome::Stored(_)) => &mut counts.stored,
                Some(ReviewFileOutcome::AlreadyUploaded(_)) => &mut counts.already_uploaded,
                Some(ReviewFileOutcome::Refused(_)) => &mut counts.refused,
                None => &mut counts.not_confirmed,
            } += 1;
        }
        counts
    }

    fn exit(&self) -> Exit {
        match &self.stop {
            Some(err) if err.next().retry => Exit::Incomplete,
            Some(_) => Exit::Error,
            None if self.counts().refused > 0 => Exit::Error,
            None => Exit::Ok,
        }
    }

    fn message(&self) -> String {
        let collection = quoted(&self.upload.collection_name);
        if let (None, [(path, Some(outcome))]) = (&self.stop, &self.files[..]) {
            return match outcome {
                ReviewFileOutcome::Stored(review) => {
                    format!("Uploaded the review of {} to {collection}.", paper(review))
                }
                ReviewFileOutcome::AlreadyUploaded(review) => {
                    format!("{collection} already has this review of {}.", paper(review))
                }
                ReviewFileOutcome::Refused(refusal) => {
                    format!("{} was refused. {}", shown(path), reason(refusal))
                }
            };
        }
        let Counts {
            stored,
            already_uploaded,
            refused,
            not_confirmed,
        } = self.counts();
        let counts =
            format!("{stored} uploaded, {already_uploaded} already there, {refused} refused");
        match &self.stop {
            Some(err) => format!(
                "{}\nStopped early: {counts}, {not_confirmed} not confirmed",
                stop_message(err)
            ),
            None => counts,
        }
    }

    fn hint(&self) -> Hint {
        if let Some(err) = &self.stop {
            let next = err.next();
            let step = match (err, next.retry) {
                (_, false) => next.step.to_owned(),
                (CliError::Review(ReviewError::Interrupted), true) => {
                    format!("Run the same command again when you're ready. {CONTINUES}")
                }
                (_, true) => format!("{} {CONTINUES}", next.step),
            };
            return Hint {
                step: Some(step),
                retry: next.retry,
                who: next.who,
            };
        }
        let refused = self.counts().refused > 0;
        Hint {
            step: refused.then(|| {
                "Fix each refused file, then run the same command again. Hub stores each file \
                 once, so the others aren't added twice."
                    .into()
            }),
            retry: false,
            who: if refused { Who::Researcher } else { Who::Agent },
        }
    }

    fn lines(&self, message: &str) -> Vec<String> {
        let mut lines = vec![message.to_owned()];
        if let [(_, Some(outcome))] = &self.files[..]
            && let ReviewFileOutcome::Stored(review) | ReviewFileOutcome::AlreadyUploaded(review) =
                outcome
        {
            lines.push(line(&review.url));
        }
        if self.files.len() > 1 {
            lines.extend(
                self.files
                    .iter()
                    .filter_map(|(path, outcome)| match outcome {
                        Some(ReviewFileOutcome::Refused(refusal)) => {
                            Some(format!("  refused  {}   {}", shown(path), reason(refusal)))
                        }
                        _ => None,
                    }),
            );
        }
        let stored = match (self.counts().stored, &self.stop) {
            (0, None) => return lines,
            (0, Some(_)) => "may have stored reviews. To take them back".to_owned(),
            (stored, Some(_)) => format!("stored at least {stored} of these. To take them back"),
            (1, None) => "stored 1 review. To take it back".to_owned(),
            (stored, None) => format!("stored {stored} reviews. To take them back"),
        };
        lines.push(String::new());
        lines.push(format!(
            "Upload {} {stored}: {}",
            self.upload.id,
            self.remove_command()
        ));
        lines
    }

    fn remove_command(&self) -> String {
        format!("valency reviews remove-upload {}", self.upload.id)
    }

    fn json(&self, message: &str, hint: &Hint) -> Value {
        let counts = self.counts();
        let status = match &self.stop {
            Some(_) => "incomplete",
            None if counts.refused > 0 => "some_refused",
            None => "uploaded",
        };
        let mut out = Map::new();
        out.insert("status".into(), json!(status));
        out.insert("message".into(), json!(message));
        out.insert("upload_id".into(), json!(self.upload.id.to_string()));
        out.insert(
            "collection".into(),
            json!({
                "id": self.upload.collection.to_string(),
                "name": self.upload.collection_name,
            }),
        );
        let stored_nothing = counts.stored == 0 && self.stop.is_none();
        out.insert(
            "remove_command".into(),
            json!((!stored_nothing).then(|| self.remove_command())),
        );
        out.insert(
            "counts".into(),
            json!({
                "stored": counts.stored,
                "already_uploaded": counts.already_uploaded,
                "refused": counts.refused,
                "not_confirmed": counts.not_confirmed,
            }),
        );
        out.insert(
            "files".into(),
            self.files
                .iter()
                .map(|(path, outcome)| file_json(path, outcome.as_ref()))
                .collect(),
        );
        out.insert(
            "stop".into(),
            self.stop.as_ref().map_or(
                Value::Null,
                |err| json!({ "reason": err.code(), "message": stop_message(err) }),
            ),
        );
        hint.add_to(&mut out);
        Value::Object(out)
    }
}

fn stop_message(err: &CliError) -> String {
    match err {
        CliError::Review(ReviewError::Interrupted) => "Stopped on Ctrl-C.".into(),
        err => err.to_string(),
    }
}

fn file_json(path: &Path, outcome: Option<&ReviewFileOutcome>) -> Value {
    let (key, review, error) = match outcome {
        Some(ReviewFileOutcome::Stored(review)) => ("stored", Some(review), None),
        Some(ReviewFileOutcome::AlreadyUploaded(review)) => {
            ("already_uploaded", Some(review), None)
        }
        Some(ReviewFileOutcome::Refused(refusal)) => ("refused", None, Some(refusal)),
        None => ("not_confirmed", None, None),
    };
    json!({
        "file": path.display().to_string(),
        "outcome": key,
        "review": review.map(|r| json!({
            "id": r.id.to_string(), "paper_title": r.paper_title, "url": r.url,
        })),
        "error": error.map(|e| json!({
            "code": e.code, "message": e.message, "path": e.path,
        })),
    })
}

fn reason(refusal: &ReviewFileRefusal) -> String {
    let message = line(&refusal.message);
    match &refusal.path {
        Some(place) => format!("{}: {message}", line(place)),
        None => message,
    }
}

fn shown(path: &Path) -> String {
    line(&path.display().to_string())
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", line(name))
}

fn paper(review: &UploadedReview) -> String {
    match &review.paper_title {
        Some(title) => quoted(title),
        None => "an untitled paper".into(),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::hub::fake::{Call, FakeHub};
    use crate::hub::{ReviewUploadId, UploadedReviewId};
    use crate::ui::fake::Script;

    const COLLECTION: CollectionId = CollectionId(uuid::Uuid::from_u128(1));

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_partway_stops_there_and_a_rerun_can_continue() {
        let folder = tempfile::tempdir().unwrap();
        for i in 0..120 {
            fs::write(folder.path().join(format!("{i:03}.json")), "{}").unwrap();
        }
        let stored = ReviewFileOutcome::Stored(UploadedReview {
            id: UploadedReviewId(uuid::Uuid::from_u128(3)),
            paper_title: None,
            url: "https://hub.valency.io/x".into(),
        });
        let hub = FakeHub::default()
            .review_delay(Duration::from_secs(10))
            .open_review_upload_replies([Ok(ReviewUpload {
                id: ReviewUploadId(uuid::Uuid::from_u128(2)),
                collection: COLLECTION,
                collection_name: "Reading group".into(),
            })])
            .add_review_files_replies([Ok(vec![stored; 50])]);
        let options = UploadOptions {
            paths: vec![folder.path().into()],
            collection: COLLECTION,
            json: true,
        };

        let ctrl_c = tokio::time::sleep(Duration::from_secs(15));
        let exit = upload(&hub, &Script::default(), options, ctrl_c).await;

        assert_eq!(exit.unwrap(), Exit::Incomplete);
        let sent: Vec<usize> = hub
            .calls()
            .iter()
            .filter_map(|call| match call {
                Call::AddReviewFiles { names, .. } => Some(names.len()),
                _ => None,
            })
            .collect();
        assert_eq!(sent, [50, 50], "the third batch never goes");
    }
}
