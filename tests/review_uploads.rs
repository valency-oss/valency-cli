use std::collections::BTreeSet;
use std::fs;
use std::path::MAIN_SEPARATOR;
use std::process::{Command, Output, Stdio};
use std::sync::Mutex;

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const COLLECTION: &str = "3e2d1c0b-9a8f-4e7d-8c6b-5a4f3e2d1c0b";
const UPLOAD: &str = "8b1e6f0a-2c4d-4e8f-9a1b-3c5d7e9f1a2b";
const REVIEW_URL: &str = "https://hub.valency.io/publish/review/W_6r533gdt_v1?view=uploaded";

fn example(name: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][name]["examples"][0].clone()
}

#[derive(Default)]
struct Collection(Mutex<BTreeSet<String>>);

impl Respond for Collection {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let body: Value = request.body_json().unwrap();
        let mut stored = self.0.lock().unwrap();
        let results: Vec<Value> = body["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                let content = file["content"].as_str().unwrap();
                if content == "bad" {
                    return json!({ "name": file["name"], "outcome": "refused", "error": {
                        "code": "invalid_ocrs", "message": "'text' is a\u{1b} required property",
                        "path": "$.findings.weaknesses[0]",
                    }});
                }
                let new = stored.insert(content.to_owned());
                let outcome = if new { "stored" } else { "already_uploaded" };
                json!({
                    "name": file["name"], "outcome": outcome,
                    "review": example("UploadedReviewV1"),
                })
            })
            .collect();
        ResponseTemplate::new(200).set_body_json(json!({ "results": results }))
    }
}

struct Fixture {
    server: MockServer,
    dir: TempDir,
}

impl Fixture {
    async fn new(files: &[(&str, &str)]) -> Fixture {
        let fixture = Fixture {
            server: MockServer::start().await,
            dir: TempDir::new().unwrap(),
        };
        let folder = fixture.dir.path().join("reviews");
        fs::create_dir(&folder).unwrap();
        for (name, text) in files {
            fs::write(folder.join(name), text).unwrap();
        }
        fixture
    }

    async fn opens(self) -> Fixture {
        Mock::given(method("POST"))
            .and(path(format!(
                "/api/cli/v1/collections/{COLLECTION}/review-uploads"
            )))
            .and(header("authorization", "Bearer tok_test"))
            .respond_with(ResponseTemplate::new(201).set_body_json(example("ReviewUploadV1")))
            .mount(&self.server)
            .await;
        self
    }

    /// Answers the next `times` requests that add files, before any mounted later.
    async fn adds(self, reply: impl Respond + 'static, times: u64) -> Fixture {
        Mock::given(method("POST"))
            .and(path(format!("/api/cli/v1/review-uploads/{UPLOAD}/reviews")))
            .respond_with(reply)
            .up_to_n_times(times)
            .mount(&self.server)
            .await;
        self
    }

    async fn answers(self, verb: &str, route: &str, reply: ResponseTemplate) -> Fixture {
        Mock::given(method(verb))
            .and(path(format!("/api/cli/v1/{route}")))
            .respond_with(reply)
            .up_to_n_times(1)
            .mount(&self.server)
            .await;
        self
    }

    fn upload(&self, paths: &[&str], json: bool) -> Output {
        let json = json.then_some("--json");
        let args = ["upload", "--collection", COLLECTION].into_iter();
        let args: Vec<_> = args.chain(json).chain(paths.iter().copied()).collect();
        self.reviews(&args).output().unwrap()
    }

    fn reviews(&self, args: &[&str]) -> Command {
        let mut cmd = Command::cargo_bin("valency").unwrap();
        cmd.arg("reviews")
            .args(args)
            .current_dir(self.dir.path())
            .env("VALENCY_HUB_URL", self.server.uri())
            .env("VALENCY_TOKEN", "tok_test")
            .env("HOME", self.dir.path())
            .env("VALENCY_NO_UPDATE_CHECK", "1")
            .stdin(Stdio::null());
        cmd
    }

    async fn sent(&self) -> Vec<Vec<String>> {
        let requests = self.server.received_requests().await.unwrap();
        requests
            .iter()
            .filter(|request| request.url.path().ends_with("/reviews"))
            .map(|request| {
                let body: Value = request.body_json().unwrap();
                let files = body["files"].as_array().unwrap().iter();
                files
                    .map(|file| file["name"].as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }
}

fn error(status: u16, code: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_json(json!({ "error": { "code": code, "message": "Hub's words." } }))
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

fn json_of(out: &Output) -> Value {
    serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {out:?}"))
}

#[tokio::test]
async fn one_file_prints_its_papers_title_and_its_address() {
    let hub = Fixture::new(&[("a.json", "\u{feff}{\n  \"é\": 1\n}\n")])
        .await
        .opens()
        .await
        .adds(Collection::default(), 3)
        .await;

    let out = hub.upload(&["reviews/a.json"], false);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        text(&out.stdout),
        format!(
            "Uploaded the review of \"On the retry storms of small services\" to \"Reading \
             group\".\n{REVIEW_URL}\n\nUpload {UPLOAD} stored 1 review. To take it back: valency \
             reviews remove-upload {UPLOAD}\n"
        )
    );
    let requests = hub.server.received_requests().await.unwrap();
    assert_eq!(
        requests[1].body_json::<Value>().unwrap(),
        json!({ "files": [{ "name": "a.json", "content": "{\n  \"é\": 1\n}\n" }] }),
        "the file's own text without its byte-order mark, and its name without its folder"
    );

    let again = hub.upload(&["reviews/a.json"], false);
    assert_eq!(again.status.code(), Some(0));
    assert_eq!(
        text(&again.stdout),
        format!(
            "\"Reading group\" already has this review of \"On the retry storms of small \
             services\".\n{REVIEW_URL}\n"
        ),
        "nothing new was stored, so there's nothing to take back"
    );
    let again = hub.upload(&["reviews/a.json"], true);
    assert_eq!(json_of(&again)["remove_command"], Value::Null);
}

#[tokio::test]
async fn a_folder_goes_in_name_order_and_names_each_refused_file() {
    let large = "x".repeat(1_000_001);
    let hub = Fixture::new(&[
        ("c.JSON", "c"),
        ("a.json", "a"),
        ("b.json", "bad"),
        ("large.json", &large),
        (".hidden.json", "hidden"),
        ("notes.txt", "notes"),
    ])
    .await
    .opens()
    .await
    .adds(Collection::default(), 1)
    .await;
    let folder = hub.dir.path().join("reviews");
    fs::write(folder.join("latin.json"), b"\xe9").unwrap();
    fs::create_dir(folder.join("more.json")).unwrap();

    let out = hub.upload(&["reviews"], false);

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(hub.sent().await, [["a.json", "b.json", "c.JSON"]]);
    assert_eq!(
        text(&out.stderr),
        "Uploading 5 reviews to \"Reading group\"\n"
    );
    let folder = format!("reviews{MAIN_SEPARATOR}");
    assert_eq!(
        text(&out.stdout),
        format!(
            "2 uploaded, 0 already there, 3 refused\n  \
             refused  {folder}b.json   $.findings.weaknesses[0]: 'text' is a required property\n  \
             refused  {folder}large.json   It's over 1,000,000 bytes, the most Hub takes in one \
             review.\n  \
             refused  {folder}latin.json   It isn't UTF-8 text.\n\n\
             Upload {UPLOAD} stored 2 reviews. To take them back: valency reviews remove-upload \
             {UPLOAD}\n\n\
             Fix each refused file, then run the same command again. Hub stores each file once, \
             so the others aren't added twice.\n"
        )
    );
}

#[tokio::test]
async fn json_has_one_result_for_each_file() {
    let hub = Fixture::new(&[("a.json", "a"), ("b.json", "bad")])
        .await
        .opens()
        .await
        .adds(Collection::default(), 1)
        .await;

    let out = hub.upload(&["reviews/b.json", "reviews/a.json"], true);

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let mut body = json_of(&out);
    assert!(body["next"].take().is_string());
    assert_eq!(
        body,
        json!({
            "status": "some_refused",
            "message": "1 uploaded, 0 already there, 1 refused",
            "upload_id": UPLOAD,
            "collection": { "id": COLLECTION, "name": "Reading group" },
            "remove_command": format!("valency reviews remove-upload {UPLOAD}"),
            "counts": { "stored": 1, "already_uploaded": 0, "refused": 1, "not_confirmed": 0 },
            "files": [
                { "file": "reviews/b.json", "outcome": "refused", "review": null, "error": {
                    "code": "invalid_ocrs", "message": "'text' is a\u{1b} required property",
                    "path": "$.findings.weaknesses[0]",
                }},
                { "file": "reviews/a.json", "outcome": "stored", "error": null, "review": {
                    "id": "d4c3b2a1-0f9e-4d8c-8b7a-6f5e4d3c2b1a",
                    "paper_title": "On the retry storms of small services", "url": REVIEW_URL,
                }},
            ],
            "stop": null, "next": null, "retry": false, "who": "researcher",
        })
    );
}

#[tokio::test]
async fn nothing_to_send_is_a_usage_error_before_hub_is_asked() {
    let hub = Fixture::new(&[("notes.txt", "notes")]).await;

    for (path, why) in [("reviews", "no .json files"), ("missing", "Couldn't read")] {
        let out = hub.upload(&[path], true);

        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error = &json_of(&out)["error"];
        assert_eq!(error["code"], "review_input_invalid");
        assert!(error["message"].as_str().unwrap().contains(why), "{error}");
    }
    assert!(hub.server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_account_that_may_not_upload_learns_it_before_a_file_is_sent() {
    for (status, code, step) in [
        (403, "review_upload_not_granted", "support@valency.io"),
        (403, "collection_edit_required", "owner or a manager"),
        (404, "collection_not_found", "--collection"),
    ] {
        let hub = Fixture::new(&[("a.json", "a")]).await;
        Mock::given(method("POST"))
            .respond_with(error(status, code))
            .mount(&hub.server)
            .await;

        let out = hub.upload(&["reviews"], true);

        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let error = &json_of(&out)["error"];
        assert_eq!(
            (&error["code"], &error["who"]),
            (&json!(code), &json!("researcher"))
        );
        assert!(error["next"].as_str().unwrap().contains(step), "{error}");
        assert!(hub.sent().await.is_empty(), "{code}");
    }
}

#[tokio::test]
async fn a_run_that_stopped_partway_continues_with_the_same_command() {
    let files: Vec<(String, String)> = (0..120)
        .map(|i| (format!("{i:03}.json"), i.to_string()))
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(n, t)| (&**n, &**t)).collect();
    let stored = files[..50].iter().map(|(_, text)| (*text).to_owned());
    let hub = Fixture::new(&files)
        .await
        .opens()
        .await
        .adds(Collection::default(), 1)
        .await
        .adds(error(503, "hub_unavailable"), 1)
        .await
        .adds(Collection(Mutex::new(stored.collect())), 3)
        .await;

    let stopped = hub.upload(&["reviews"], true);
    let body = json_of(&stopped);
    assert_eq!(stopped.status.code(), Some(75), "{body}");
    assert_eq!(
        (&body["status"], &body["stop"]["reason"], &body["retry"]),
        (
            &json!("incomplete"),
            &json!("hub_unavailable"),
            &json!(true)
        )
    );
    assert_eq!(
        body["counts"],
        json!({ "stored": 50, "already_uploaded": 0, "refused": 0, "not_confirmed": 70 })
    );
    let next = body["next"].as_str().unwrap();
    assert!(next.contains("run the same command again"), "{next}");
    assert_eq!(body["upload_id"], UPLOAD);

    let again = hub.upload(&["reviews"], false);
    let said = text(&again.stdout);
    assert_eq!(again.status.code(), Some(0), "{said}");
    assert!(
        said.starts_with("70 uploaded, 50 already there, 0 refused\n"),
        "{said}"
    );
    let sizes: Vec<usize> = hub.sent().await.iter().map(Vec::len).collect();
    assert_eq!(sizes, [50, 50, 50, 50, 20]);
}

#[tokio::test]
async fn a_refusal_partway_that_no_rerun_fixes_exits_1_and_keeps_the_upload_id() {
    let hub = Fixture::new(&[("a.json", "a")])
        .await
        .opens()
        .await
        .adds(error(403, "review_upload_not_granted"), 1)
        .await;

    let out = hub.upload(&["reviews"], true);

    let body = json_of(&out);
    assert_eq!(out.status.code(), Some(1), "{body}");
    assert_eq!(body["status"], "incomplete");
    assert_eq!(body["retry"], false);
    assert_eq!(body["upload_id"], UPLOAD);
}

#[tokio::test]
async fn a_rate_limit_is_waited_out_or_left_for_a_rerun() {
    let limit = |seconds| ResponseTemplate::new(429).insert_header("retry-after", seconds);
    let hub = Fixture::new(&[("a.json", "a")])
        .await
        .opens()
        .await
        .adds(limit("0"), 1)
        .await
        .adds(Collection::default(), 1)
        .await
        .adds(limit("600"), 1)
        .await;

    let waited = hub.upload(&["reviews"], true);
    assert_eq!(waited.status.code(), Some(0), "{waited:?}");

    let left = hub.upload(&["reviews"], true);
    assert_eq!(left.status.code(), Some(75), "{left:?}");
    assert_eq!(json_of(&left)["stop"]["reason"], "rate_limited");
}

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_partway_says_so_and_keeps_what_it_stored() {
    let files: Vec<String> = (0..60).map(|i| format!("{i:02}.json")).collect();
    let files: Vec<(&str, &str)> = files.iter().map(|name| (&**name, &**name)).collect();
    let slow = ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(30));
    let hub = Fixture::new(&files)
        .await
        .opens()
        .await
        .adds(Collection::default(), 1)
        .await
        .adds(slow, 1)
        .await;

    let child = hub
        .reviews(&["upload", "--collection", COLLECTION, "--json", "reviews"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    while hub.sent().await.len() < 2 {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let interrupt = format!("kill -INT {}", child.id());
    assert!(
        Command::new("sh")
            .args(["-c", &interrupt])
            .status()
            .unwrap()
            .success()
    );
    let out = child.wait_with_output().unwrap();

    let body = json_of(&out);
    assert_eq!(out.status.code(), Some(75), "{body}");
    assert_eq!(
        body["stop"],
        json!({ "reason": "interrupted", "message": "Stopped on Ctrl-C." })
    );
    assert_eq!(
        (&body["counts"]["stored"], &body["counts"]["not_confirmed"]),
        (&json!(50), &json!(10))
    );
}

fn ok(body: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

#[tokio::test]
async fn uploads_lists_each_one_with_who_made_it() {
    let mut theirs = example("ReviewUploadV1");
    theirs["id"] = COLLECTION.into();
    theirs["reviews"] = 1.into();
    theirs["uploaded_by_you"] = false.into();
    let both = json!({ "uploads": [example("ReviewUploadV1"), theirs] });
    let route = format!("collections/{COLLECTION}/review-uploads");
    let hub = Fixture::new(&[])
        .await
        .answers("GET", &route, ok(both.clone()))
        .await
        .answers("GET", &route, ok(both))
        .await
        .answers("GET", &route, ok(json!({ "uploads": [] })))
        .await;
    let page = format!("https://hub.valency.io/saved/{COLLECTION}");
    let list = ["uploads", "--collection", &page];

    let out = hub.reviews(&list).output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        text(&out.stdout),
        format!(
            "Uploads to \"Reading group\", newest first\n  \
             {UPLOAD}  2027-01-05 10:00 UTC  2 reviews, by you\n  \
             {COLLECTION}  2027-01-05 10:00 UTC  1 review, by someone else\n"
        )
    );

    let body = json_of(
        &hub.reviews(&[&list[..], &["--json"]].concat())
            .output()
            .unwrap(),
    );
    assert_eq!(body["status"], "listed");
    assert_eq!(
        body["uploads"][0],
        json!({
            "upload_id": UPLOAD, "created_at": "2027-01-05T10:00:00Z", "reviews": 2,
            "uploaded_by_you": true,
        })
    );

    let none = hub.reviews(&list).output().unwrap();
    assert_eq!(none.status.code(), Some(0), "{none:?}");
    assert_eq!(
        text(&none.stdout),
        "This collection has no uploaded reviews.\n"
    );
}

#[tokio::test]
async fn remove_upload_without_a_terminal_removes_nothing_until_yes() {
    let route = format!("review-uploads/{UPLOAD}");
    let read = || ok(example("ReviewUploadV1"));
    let hub = Fixture::new(&[])
        .await
        .answers("GET", &route, read())
        .await
        .answers("GET", &route, read())
        .await
        .answers("DELETE", &route, ok(example("ReviewUploadRemovedV1")))
        .await;

    let unasked = hub
        .reviews(&["remove-upload", UPLOAD, "--json"])
        .output()
        .unwrap();
    assert_eq!(unasked.status.code(), Some(2), "{unasked:?}");
    let error = &json_of(&unasked)["error"];
    assert_eq!(error["code"], "confirmation_needed");
    assert_eq!(
        error["message"],
        "This removes the whole upload from \"Reading group\": 2 reviews, and any added before you answer. This cannot be undone. Continue?"
    );
    assert_eq!(hub.server.received_requests().await.unwrap().len(), 1);

    let out = hub
        .reviews(&["remove-upload", UPLOAD, "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(
        text(&out.stdout),
        "Removed 2 reviews from \"Reading group\".\n"
    );
}

#[tokio::test]
async fn a_removal_whose_answer_was_lost_is_safe_to_repeat() {
    let route = format!("review-uploads/{UPLOAD}");
    let hub = Fixture::new(&[])
        .await
        .answers("GET", &route, ok(example("ReviewUploadV1")))
        .await
        .answers("DELETE", &route, ResponseTemplate::new(502))
        .await
        .answers("GET", &route, error(404, "review_upload_not_found"))
        .await;
    let remove = ["remove-upload", UPLOAD, "--yes", "--json"];

    let lost = hub.reviews(&remove).output().unwrap();
    assert_eq!(lost.status.code(), Some(75), "{lost:?}");
    let error = &json_of(&lost)["error"];
    assert_eq!(error["code"], "review_upload_removal_unconfirmed");
    assert_eq!(
        (&error["retry"], &error["upload_id"]),
        (&json!(true), &json!(UPLOAD))
    );

    let again = hub.reviews(&remove).output().unwrap();
    assert_eq!(again.status.code(), Some(1), "{again:?}");
    assert_eq!(json_of(&again)["error"]["code"], "review_upload_not_found");
}
