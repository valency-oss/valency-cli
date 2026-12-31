mod contract;
mod review_uploads;
mod scenario;
mod smoke;

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use bytes::Bytes;
use http::{HeaderMap, Request, Response, StatusCode};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use contract::Contract;
use scenario::Scenario;

const MAX_REQUEST_BYTES: usize = 32 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const HUB_MAX_REVIEW_FILES_BYTES: usize = 2_500_000;

struct HubState {
    contract: Contract,
    scenario: Scenario,
    calls: usize,
    violations: usize,
    rejected_invalid_tokens: usize,
    check_calls: usize,
    expected_file: Option<(usize, String)>,
    expected_fields: BTreeMap<String, String>,
}

pub struct ServerHandle {
    pub origin: String,
    state: Arc<Mutex<HubState>>,
    shutdown: Option<oneshot::Sender<()>>,
    join: Option<tokio::task::JoinHandle<Result<()>>>,
}

impl ServerHandle {
    pub fn calls(&self) -> usize {
        self.state.lock().expect("hub state mutex").calls
    }

    pub fn rejected_invalid_tokens(&self) -> usize {
        self.state
            .lock()
            .expect("hub state mutex")
            .rejected_invalid_tokens
    }

    pub fn check_calls(&self) -> usize {
        self.state.lock().expect("hub state mutex").check_calls
    }

    pub fn release(&self) {
        self.state.lock().expect("hub state mutex").scenario.hold = false;
    }

    async fn stop(mut self) -> Result<(usize, usize)> {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(join) = self.join.take() {
            join.await.context("joining local Hub server task")??;
        }
        let guard = self.state.lock().expect("hub state mutex");
        Ok((guard.calls, guard.violations))
    }
}

pub fn run(root: &Path, hold: bool, smoke_cli: Option<PathBuf>) -> Result<()> {
    let contract_path = root.join("contract/cli_v1.openapi.json");
    let contract = Contract::load(&contract_path)?;

    if smoke_cli.is_some() {
        smoke::check_validator(&contract)?;
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("starting tokio runtime")?;

    runtime.block_on(async move {
        let mut server = start_server(contract, hold || smoke_cli.is_some()).await?;
        let outcome = if let Some(cli) = smoke_cli {
            let origin = server.origin.clone();
            let state = Arc::clone(&server.state);
            let smoke_handle = ServerHandle {
                origin,
                state,
                shutdown: None,
                join: None,
            };
            tokio::task::spawn_blocking(move || smoke::run_flow(&smoke_handle, &cli))
                .await
                .context("joining smoke task")?
        } else {
            let mut stdout = io::stdout().lock();
            let _ = writeln!(stdout, "{}", server.origin);
            let _ = stdout.flush();
            drop(stdout);
            let join = server.join.take().expect("server join handle");
            let ctrl_c = tokio::signal::ctrl_c();
            tokio::pin!(ctrl_c);
            tokio::pin!(join);
            tokio::select! {
                res = &mut ctrl_c => {
                    res.context("waiting for Ctrl-C")?;
                    if let Some(tx) = server.shutdown.take() {
                        let _ = tx.send(());
                    }
                    join.await.context("joining local Hub server task")??;
                    Ok(())
                }
                res = &mut join => {
                    server.shutdown.take();
                    res.context("joining local Hub server task")??;
                    Ok(())
                }
            }
        };

        let (calls, violations) = server.stop().await?;
        let _ = writeln!(io::stderr(), "{calls} requests, {violations} violations");
        outcome?;
        if violations > 0 {
            bail!("{violations} contract or fixture violation(s)");
        }
        Ok(())
    })
}

async fn start_server(contract: Contract, hold: bool) -> Result<ServerHandle> {
    let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))
        .await
        .context("binding loopback listener")?;
    let port = listener.local_addr()?.port();
    let origin = format!("http://127.0.0.1:{port}");
    let scenario = Scenario::new(&contract, origin.clone(), hold)?;

    let state = Arc::new(Mutex::new(HubState {
        contract,
        scenario,
        calls: 0,
        violations: 0,
        rejected_invalid_tokens: 0,
        check_calls: 0,
        expected_file: None,
        expected_fields: BTreeMap::new(),
    }));
    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

    let server_state = Arc::clone(&state);
    let join = tokio::spawn(async move {
        let mut connections = tokio::task::JoinSet::new();
        let outcome = loop {
            tokio::select! {
                _ = &mut shutdown_rx => break Ok(()),
                Some(_) = connections.join_next(), if !connections.is_empty() => {}
                accepted = listener.accept() => {
                    match accepted {
                        Ok((stream, _)) => {
                            let conn_state = Arc::clone(&server_state);
                            connections.spawn(async move {
                                let io = TokioIo::new(stream);
                                let service_state = Arc::clone(&conn_state);
                                let service = service_fn(move |req| {
                                    let req_state = Arc::clone(&service_state);
                                    async move {
                                        Ok::<_, std::convert::Infallible>(
                                            handle_http(req, req_state).await,
                                        )
                                    }
                                });
                                if let Err(err) = http1::Builder::new().serve_connection(io, service).await
                                    && !err.is_incomplete_message()
                                    && !err.is_closed()
                                {
                                    conn_state.lock().expect("hub state mutex").violations += 1;
                                    let _ = writeln!(io::stderr(), "HTTP connection error: {err}");
                                }
                            });
                        }
                        Err(err) if matches!(
                            err.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::WouldBlock
                                | io::ErrorKind::ConnectionAborted
                                | io::ErrorKind::ConnectionReset
                        ) => {
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        Err(err) => {
                            break Err(anyhow!(err)).context("accepting loopback connection");
                        }
                    }
                }
            }
        };
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            while connections.join_next().await.is_some() {}
        })
        .await;
        connections.abort_all();
        outcome
    });

    Ok(ServerHandle {
        origin,
        state,
        shutdown: Some(shutdown_tx),
        join: Some(join),
    })
}

async fn handle_http(req: Request<Incoming>, state: Arc<Mutex<HubState>>) -> Response<Full<Bytes>> {
    let method = req.method().as_str().to_owned();
    let path = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    let headers = req.headers().clone();

    let result = read_fixed_body(req).await.and_then(|raw| {
        let mut hub = state.lock().expect("hub state mutex");
        hub.dispatch(&method, &path, &headers, &raw)
    });

    match result {
        Ok((status, reply)) => {
            let _ = writeln!(io::stderr(), "{method} {path} -> {status}");
            let mut builder = Response::builder().status(status);
            let body = match reply {
                Some(value) => {
                    let bytes = serde_json::to_vec(&value).expect("serializing reply JSON");
                    builder = builder
                        .header(http::header::CONTENT_TYPE, "application/json")
                        .header(http::header::CONTENT_LENGTH, bytes.len());
                    Bytes::from(bytes)
                }
                None => Bytes::new(),
            };
            builder.body(Full::new(body)).expect("valid HTTP response")
        }
        Err(err) => {
            {
                let mut hub = state.lock().expect("hub state mutex");
                hub.violations += 1;
            }
            let _ = writeln!(io::stderr(), "{method} {path} -> 500 ({err:#})");
            let msg = Bytes::from_static(b"Fixture or contract mismatch");
            Response::builder()
                .status(StatusCode::INTERNAL_SERVER_ERROR)
                .header(http::header::CONTENT_TYPE, "text/plain; charset=utf-8")
                .header(http::header::CONTENT_LENGTH, msg.len())
                .body(Full::new(msg))
                .expect("valid error response")
        }
    }
}

async fn read_fixed_body(req: Request<Incoming>) -> Result<Bytes> {
    if req.headers().contains_key(http::header::TRANSFER_ENCODING) {
        bail!("expected a fixed-length request");
    }
    if let Some(len) = req.headers().get(http::header::CONTENT_LENGTH) {
        let parsed: usize = len
            .to_str()
            .context("invalid Content-Length")?
            .trim()
            .parse()
            .context("invalid Content-Length integer")?;
        if parsed > MAX_REQUEST_BYTES {
            bail!("use a small fixture paper");
        }
    }
    let collected = tokio::time::timeout(
        REQUEST_TIMEOUT,
        Limited::new(req.into_body(), MAX_REQUEST_BYTES).collect(),
    )
    .await
    .context("request body timed out")?
    .map_err(|err| anyhow!("reading request body: {err}"))?;
    Ok(collected.to_bytes())
}

impl HubState {
    fn dispatch(
        &mut self,
        method: &str,
        path: &str,
        headers: &HeaderMap,
        raw: &[u8],
    ) -> Result<(u16, Option<Value>)> {
        self.calls += 1;
        if method == "POST" && path == "/release" {
            self.scenario.hold = false;
            return Ok((204, None));
        }
        if method == "POST" && path == "/bucket" {
            let Some((expected_size, expected_sha)) = &self.expected_file else {
                bail!("unexpected credentials or upload");
            };
            if headers.contains_key(http::header::AUTHORIZATION) {
                bail!("unexpected credentials or upload");
            }
            let archive = unpack_multipart(headers, raw, &self.expected_fields)?;
            let actual_sha = sha256_hex(&archive);
            if archive.len() != *expected_size || actual_sha != *expected_sha {
                bail!("archive differs from submission");
            }
            self.scenario.upload()?;
            return Ok((204, None));
        }

        let routed = self.contract.route(method, path, headers, raw)?;
        if routed.template == "/api/cli/v1/review-uploads/{upload_id}/reviews"
            && raw.len() > HUB_MAX_REVIEW_FILES_BYTES
        {
            bail!("review files over Hub's request limit");
        }
        let mut next = self.scenario.clone();
        let auth = headers
            .get(http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        let (status, reply) = if !matches!(
            auth,
            Some("Bearer tok_fixture" | review_uploads::NOT_APPROVED_TO_UPLOAD)
        ) {
            if auth == Some("Bearer invalid") {
                self.rejected_invalid_tokens += 1;
            }
            (
                401,
                Some(json!({
                    "error": {
                        "code": "cli_token_invalid",
                        "message": "Invalid token.",
                    }
                })),
            )
        } else {
            next.handle(
                &self.contract,
                method,
                &routed.template,
                &routed.params,
                headers,
                routed.body.as_ref(),
            )?
        };

        self.contract
            .validate_reply(method, &routed.template, status, reply.as_ref())?;

        if status == 204 && routed.template == "/api/cli/v1/check" {
            self.check_calls += 1;
        }
        if status == 201 && routed.template == "/api/cli/v1/submissions" {
            let req_body = routed.body.as_ref().context("missing submissions body")?;
            let size = req_body
                .pointer("/file/size")
                .and_then(Value::as_u64)
                .context("submission missing file.size")? as usize;
            let sha = req_body
                .pointer("/file/sha256")
                .and_then(Value::as_str)
                .context("submission missing file.sha256")?
                .to_owned();
            let fields_obj = reply
                .as_ref()
                .and_then(|r| r.pointer("/upload/fields"))
                .and_then(Value::as_object)
                .context("submission reply missing upload.fields")?;
            let mut fields = BTreeMap::new();
            for (k, v) in fields_obj {
                fields.insert(
                    k.clone(),
                    v.as_str()
                        .context("upload field must be a string")?
                        .to_owned(),
                );
            }
            self.expected_file = Some((size, sha));
            self.expected_fields = fields;
        }

        self.scenario = next;
        Ok((status, reply))
    }
}

fn sha256_hex(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn unpack_multipart(
    headers: &HeaderMap,
    raw: &[u8],
    expected_fields: &BTreeMap<String, String>,
) -> Result<Vec<u8>> {
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .context("missing Content-Type")?;
    let boundary = parse_multipart_boundary(content_type)?;

    let first_delim = format!("--{boundary}");
    let next_delim = format!("\r\n--{boundary}");

    let mut rest = raw
        .strip_prefix(first_delim.as_bytes())
        .ok_or_else(|| anyhow!("expected a multipart upload"))?;

    let mut parts: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut saw_file = false;
    loop {
        if rest.starts_with(b"--") {
            break;
        }
        rest = rest
            .strip_prefix(b"\r\n")
            .ok_or_else(|| anyhow!("malformed multipart boundary"))?;

        let header_end = find_subslice(rest, b"\r\n\r\n")
            .ok_or_else(|| anyhow!("malformed multipart part headers"))?;
        let header_block =
            std::str::from_utf8(&rest[..header_end]).context("non-UTF-8 multipart part headers")?;
        let body_start = header_end + 4;

        let next_pos = find_subslice(&rest[body_start..], next_delim.as_bytes())
            .ok_or_else(|| anyhow!("unterminated multipart part"))?;
        let part_body = &rest[body_start..body_start + next_pos];
        rest = &rest[body_start + next_pos + next_delim.len()..];

        let name = parse_content_disposition_name(header_block)?;
        if saw_file {
            bail!("upload file part must be last");
        }
        if parts.contains_key(&name) {
            bail!("duplicate upload field");
        }
        if name == "file" {
            saw_file = true;
        }
        parts.insert(name, part_body.to_vec());
    }

    let archive = parts
        .remove("file")
        .ok_or_else(|| anyhow!("expected the issued upload fields and one file"))?;
    let expected: BTreeMap<String, Vec<u8>> = expected_fields
        .iter()
        .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
        .collect();
    if parts != expected {
        bail!("expected the issued upload fields and one file");
    }
    Ok(archive)
}

fn parse_multipart_boundary(content_type: &str) -> Result<String> {
    let mut sections = content_type.split(';');
    let media = sections.next().unwrap_or("").trim().to_ascii_lowercase();
    if media != "multipart/form-data" {
        bail!("expected a multipart upload");
    }
    for param in sections {
        let Some((k, v)) = param.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case("boundary") {
            let trimmed = v.trim();
            let unquoted = trimmed
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(trimmed);
            if !unquoted.is_empty() {
                return Ok(unquoted.to_owned());
            }
        }
    }
    bail!("multipart Content-Type missing boundary")
}

fn parse_content_disposition_name(headers: &str) -> Result<String> {
    for line in headers.split("\r\n") {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("content-disposition") {
            continue;
        }
        let mut sections = value.split(';');
        let disposition = sections.next().unwrap_or("").trim();
        if !disposition.eq_ignore_ascii_case("form-data") {
            bail!("expected form-data Content-Disposition");
        }
        for param in sections {
            let Some((pk, pv)) = param.split_once('=') else {
                continue;
            };
            if pk.trim().eq_ignore_ascii_case("name") {
                let trimmed = pv.trim();
                let unquoted = trimmed
                    .strip_prefix('"')
                    .and_then(|s| s.strip_suffix('"'))
                    .unwrap_or(trimmed);
                return Ok(unquoted.to_owned());
            }
        }
    }
    bail!("multipart part missing Content-Disposition name")
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    fn contract() -> Contract {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("workspace root");
        Contract::load(&root.join("contract/cli_v1.openapi.json")).expect("load contract")
    }

    #[test]
    fn validator_self_check_rejects_empty_objects() {
        smoke::check_validator(&contract()).expect("validator rejects invalid empty objects");
    }

    #[test]
    fn unpack_multipart_verifies_fields_and_rejects_duplicates() {
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("multipart/form-data; boundary=BOUND"),
        );
        let body = concat!(
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"key\"\r\n\r\n",
            "uploads/test.tar.gz\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"file\"; filename=\"paper.tar.gz\"\r\n",
            "Content-Type: application/gzip\r\n\r\n",
            "ARCHIVE-BYTES\r\n",
            "--BOUND--\r\n",
        );
        let mut expected = BTreeMap::new();
        expected.insert("key".into(), "uploads/test.tar.gz".into());

        let archive = unpack_multipart(&headers, body.as_bytes(), &expected).expect("valid upload");
        assert_eq!(archive, b"ARCHIVE-BYTES");

        let dup_body = concat!(
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"key\"\r\n\r\n",
            "a\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"key\"\r\n\r\n",
            "b\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"file\"\r\n\r\n",
            "ARCHIVE-BYTES\r\n",
            "--BOUND--\r\n",
        );
        let err = unpack_multipart(&headers, dup_body.as_bytes(), &expected).unwrap_err();
        assert!(err.to_string().contains("duplicate upload field"), "{err}");

        let wrong_order_body = concat!(
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"file\"; filename=\"paper.tar.gz\"\r\n",
            "Content-Type: application/gzip\r\n\r\n",
            "ARCHIVE-BYTES\r\n",
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"key\"\r\n\r\n",
            "uploads/test.tar.gz\r\n",
            "--BOUND--\r\n",
        );
        let err = unpack_multipart(&headers, wrong_order_body.as_bytes(), &expected).unwrap_err();
        assert!(
            err.to_string().contains("upload file part must be last"),
            "{err}"
        );

        let attachment_body = concat!(
            "--BOUND\r\n",
            "Content-Disposition: form-data; name=\"key\"\r\n\r\n",
            "uploads/test.tar.gz\r\n",
            "--BOUND\r\n",
            "Content-Disposition: attachment; name=\"file\"\r\n\r\n",
            "ARCHIVE-BYTES\r\n",
            "--BOUND--\r\n",
        );
        let err = unpack_multipart(&headers, attachment_body.as_bytes(), &expected).unwrap_err();
        assert!(
            err.to_string()
                .contains("expected form-data Content-Disposition"),
            "{err}"
        );
    }

    #[test]
    fn scenario_rejects_stale_revision_and_preserves_edited_response() {
        let c = contract();
        let origin = "http://127.0.0.1:40000".to_owned();
        let scenario = Scenario::new(&c, origin.clone(), false).expect("init scenario");
        let mut hub = HubState {
            contract: c,
            scenario,
            calls: 0,
            violations: 0,
            rejected_invalid_tokens: 0,
            check_calls: 0,
            expected_file: None,
            expected_fields: BTreeMap::new(),
        };

        let mut auth_json = HeaderMap::new();
        auth_json.insert(
            http::header::AUTHORIZATION,
            HeaderValue::from_static("Bearer tok_fixture"),
        );
        auth_json.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let payload = b"archive";
        let mut create_body = hub.contract.example("CreateSubmissionV1").unwrap();
        create_body["target"] = Value::Null;
        create_body["file"]["size"] = json!(payload.len());
        create_body["file"]["sha256"] = json!(sha256_hex(payload));
        let (status, created) = hub
            .dispatch(
                "POST",
                "/api/cli/v1/submissions",
                &auth_json,
                &serde_json::to_vec(&create_body).unwrap(),
            )
            .expect("create submission");
        assert_eq!(status, 201);
        let sub_id = created.unwrap()["id"].as_str().unwrap().to_owned();
        hub.scenario.upload().expect("upload");

        let (_, meta) = hub
            .dispatch(
                "GET",
                &format!("/api/cli/v1/submissions/{sub_id}/metadata"),
                &auth_json,
                b"",
            )
            .expect("get metadata");
        let meta = meta.unwrap();
        let etag = meta["etag"].as_str().unwrap().to_owned();
        let mut patch_headers = auth_json.clone();
        patch_headers.insert("If-Match", HeaderValue::from_str(&etag).unwrap());
        let patch_body = json!({ "metadata": meta["metadata"] });
        hub.dispatch(
            "PATCH",
            &format!("/api/cli/v1/submissions/{sub_id}"),
            &patch_headers,
            &serde_json::to_vec(&patch_body).unwrap(),
        )
        .expect("patch metadata");

        let choice_body = json!({ "review": true, "doi": false });
        hub.dispatch(
            "PUT",
            &format!("/api/cli/v1/submissions/{sub_id}/review-choice"),
            &auth_json,
            &serde_json::to_vec(&choice_body).unwrap(),
        )
        .expect("review choice");

        let finalize_body = hub.contract.example("FinalizeV1").unwrap();
        hub.dispatch(
            "POST",
            &format!("/api/cli/v1/submissions/{sub_id}/finalize"),
            &auth_json,
            &serde_json::to_vec(&finalize_body).unwrap(),
        )
        .expect("finalize");

        let (_, reviews) = hub
            .dispatch(
                "GET",
                &format!("/api/cli/v1/submissions/{sub_id}/reviews?view=full"),
                &auth_json,
                b"",
            )
            .expect("get reviews");
        let reviews = reviews.unwrap();
        let version_id = reviews["target"]["work_version_id"].as_str().unwrap();
        let review_id = reviews["items"][0]["id"].as_str().unwrap();
        let finding_id = reviews["items"][0]["findings"][0]["id"].as_str().unwrap();

        let resp_id = uuid::Uuid::new_v4().to_string();
        let post_body = json!({
            "response_id": resp_id,
            "finding_id": finding_id,
            "status": "will_address",
            "body": "Initial reply.",
        });
        let (_, posted) = hub
            .dispatch(
                "POST",
                &format!("/api/cli/v1/work-versions/{version_id}/reviews/{review_id}/responses"),
                &auth_json,
                &serde_json::to_vec(&post_body).unwrap(),
            )
            .expect("post response");
        let rev1 = posted.unwrap()["revision"].as_str().unwrap().to_owned();

        let resp_path = format!(
            "/api/cli/v1/work-versions/{version_id}/reviews/{review_id}/responses/{resp_id}"
        );
        let mut rev1_headers = auth_json.clone();
        rev1_headers.insert(
            "If-Match",
            HeaderValue::from_str(&format!("\"{rev1}\"")).unwrap(),
        );
        let edit_body = json!({ "status": "addressed", "body": "Edited reply." });
        let (_, edited) = hub
            .dispatch(
                "PATCH",
                &resp_path,
                &rev1_headers,
                &serde_json::to_vec(&edit_body).unwrap(),
            )
            .expect("edit with current revision");
        let rev2 = edited.unwrap()["revision"].as_str().unwrap().to_owned();
        assert_ne!(rev1, rev2);

        let stale_edit = hub.dispatch(
            "PATCH",
            &resp_path,
            &rev1_headers,
            &serde_json::to_vec(&json!({ "body": "Stale overwrite." })).unwrap(),
        );
        assert!(
            stale_edit
                .unwrap_err()
                .to_string()
                .contains("stale response revision")
        );

        let stale_delete = hub.dispatch("DELETE", &resp_path, &rev1_headers, b"");
        assert!(
            stale_delete
                .unwrap_err()
                .to_string()
                .contains("stale response revision")
        );

        let (_, after) = hub
            .dispatch(
                "GET",
                &format!("/api/cli/v1/work-versions/{version_id}/reviews?view=full"),
                &auth_json,
                b"",
            )
            .expect("read reviews after stale writes");
        let saved = &after.unwrap()["items"][0]["findings"][0]["responses"][0];
        assert_eq!(saved["body"], "Edited reply.");
        assert_eq!(saved["status"], "addressed");
        assert_eq!(saved["revision"], rev2);
    }

    #[test]
    fn route_rejects_invalid_uuid_format_in_path() {
        let c = contract();
        let err = c
            .route(
                "GET",
                "/api/cli/v1/works/not-a-uuid",
                &HeaderMap::new(),
                b"",
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("work_id") || err.to_string().contains("schema"),
            "{err:#}"
        );
    }
}
