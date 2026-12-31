# Run a paper through a local Hub

From the repo root, build the CLI and run the stateful, contract-checked local Hub via `cargo xtask local-hub`. The harness lives in `xtask` (`dist = false`), so it adds no dependencies to the released `valency` binary and runs identically on Linux, macOS, and Windows.

```sh
cargo build --locked
cargo xtask local-hub --smoke target/debug/valency
```

The smoke test runs a real binary in a temporary home and paper folder. It checks missing and rejected tokens, questions, dry run, upload, a review without a DOI, wait timeout and recovery, idempotent reply, edit, acknowledgment, undo, deletion, and review uploads. It rejects deliberately invalid request and response bodies before starting. A mismatch fails the run.

## Try an installed binary or give an agent a task

Start a fresh server for each paper. It prints its loopback URL on stdout and logs requests on stderr. Stop with Ctrl-C to discard the session and report violations.

```sh
cargo xtask local-hub --hold
```

In another shell, substitute the port it printed. Use synthetic data only. Run the following in a disposable shell so your normal configuration stays separate.

```sh
export VALENCY_HUB_URL=http://127.0.0.1:PORT
export VALENCY_TOKEN=tok_fixture VALENCY_NO_UPDATE_CHECK=1
export NO_PROXY=127.0.0.1 no_proxy=127.0.0.1
export HOME="$(mktemp -d)"
export XDG_CONFIG_HOME="$HOME" APPDATA="$HOME"
mkdir "$HOME/paper" && cd "$HOME/paper"
printf '%s\n' '%PDF-1.7' 'fixture' > paper.pdf
valency init --questions --json
```

Give the participant the installed skill and the following brief.

> Submit this paper unattended for Ada Lovelace (ada@example.edu), the sole author.
> Ada confirms the author attestation, first listed license and field, no AI use or ancillary
> material. Request a review without a DOI and leave the paper unpublished. Wait up to one
> second. Once ready, read the review, promise to clarify the variance assumption, mark
> responses done and verify the saved reply.

With `--hold`, expect exit 75 on a one-second review wait. From the configured shell, run `curl --noproxy '*' -X POST "$VALENCY_HUB_URL/release"` and retry. Omit `--hold` for immediate delivery. Unset `VALENCY_TOKEN` for a local error or use `VALENCY_TOKEN=invalid` for HTTP 401.

To try `valency reviews upload`, `uploads` and `remove-upload`, use collection `3e2d1c0b-9a8f-4e7d-8c6b-5a4f3e2d1c0b`. The fixture stores any JSON file that has `findings` and refuses the rest. Set `VALENCY_TOKEN=tok_not_approved` for an account that may not upload reviews.

The fixture supports one new submission with `review_only`, one review, and one finding. It checks declared methods, parameters, JSON bodies, and statuses against the vendored OpenAPI document (`contract/cli_v1.openapi.json`). The separate multipart endpoint checks archive size and digest (32 MiB request limit). Unsupported workflows and stale writes fail as fixture violations. It does not parse the PDF, publish, implement every Hub rule, or simulate multiple users.
