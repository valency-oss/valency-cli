# Valency's review: wait, read, respond, mark done

Consult this reference when checking, waiting for, reading, or responding to a Valency review on
Hub. Run `valency reviews <command> --help` before first using a subcommand for its full flags,
JSON fields, and exit codes.

## Key facts and workspace hygiene

- **Visibility and gates:** Replies to findings may appear publicly with the review once the
  version is published; replies to requested changes stay with the author team. `valency reviews done`
  records the researcher's acknowledgment that every listed review was read and they are finished
  responding, clearing Hub's Publish/DOI gate (Hub accepts it even when findings remain
  unanswered). With the researcher present, confirm replies, edits, deletes, and marking done unless
  they asked you to handle them directly; on an unattended run, act according to their instructions.
- **Exact targets and idempotency:** Pass an exact target (`--version` from
  `target.work_version_id`, or `--submission` while still an upload) on every write. Generate one
  UUID v4 per intended reply and keep it as `--response-id` (or in a `--batch` file) so retries
  replay instead of duplicating. Pass `--if-revision` from `show --json` or the last receipt on
  `edit` and `delete`.
- **Keep review files out of the paper folder:** Store saved reviews, `reply.md`, and
  `replies.json` in a private temporary folder created with
  `mktemp -d "${TMPDIR:-/tmp}/valency-reviews.XXXXXX"` (carry the printed path across commands;
  `$REVIEWS` below stands for it). Files inside the paper folder can be packed into the next
  submission, and a full read can include private requested changes.

## Find a review from an earlier round

Run `valency versions --json` in the paper folder or `valency versions --work <work_id> --json`
from another checkout. Choose from `versions[]` by `lifecycle`, `created_at`, `version_notes`
and `review_status`. Drafts have a null `version_number`. For each round you want to compare,
pass its `work_version_id` to `valency reviews show --version <id> --json`. Keep the IDs
separate. A replaced draft is read-only, and a finding label can recur in a later review.

## Wait for the review

```sh
valency reviews status --json --wait 20m
```

- **Exit 0 (`status` `ready`):** Read with the command in `next`. Use `--version` with
  `target.work_version_id` or, for an upload, `--submission` with `target.submission_id`.
  `request` may be null. A null `review_choice.review_request_id` at submission can mean Hub
  is still parsing. Check status from the linked folder before requesting another review.
- **Exit 1:** Settled without a review (`not_requested`, `failed`, `cancelled`, `unavailable`,
  `unknown`) or Hub refused the read. Report `message`, `next`, and `review_url`.
- **Requesting or retrying:** If `valency_review` says `available` is `true` (for example after a
  failed or cancelled review, or when none was requested yet), follow `next`, or run:
  ```sh
  valency reviews request --json --version <id> --wait 20m
  ```
  Use `--version` with `target.work_version_id` for versions, or `--submission` with
  `target.submission_id` for open uploads. It is safe to repeat: Hub returns `requested` when a
  new request is created, `existing` if an active or delivered review is already on the target,
  or `awaiting_parse` while parsing finishes. Hub enforces the weekly review quota
  (`review_limit_reached`) and a 24-hour failed-attempt cap (`review_retry_limit_reached`); both
  include `next_review_at` when known (otherwise check availability later with `valency reviews status`).
- **Exit 75 (`status` `incomplete`):** Follow `next` and `who`. If `retry` is false,
  resolve the blocker first (for example, resume the upload). Otherwise wait as directed and
  rerun. Switch to `--version` once
  `target.work_version_id` is set, and add `--request` only with an id you were given or saw in
  `request.id`. After about an hour of exit 75, stop and hand back the command to continue later.
- Without `[hub]` in `valency.toml`, pass `--work <id>` (and `--request <id>` when set).

## Read and filter

```sh
valency reviews show --json --version <id> > "$REVIEWS/review.json"
valency reviews show --json --version <id> --needs-response
valency reviews show --json --version <id> --kind weakness --min-severity major
```

Each review in `items` has `id`, opinion, and `findings`; each finding has `id`, `response_state`,
and `responses` (each response has `id` and `revision` for `--if-revision`). In `counts`,
`needs_response` is across all reviews and `needs_response_shown` is for the filtered findings.
When summarizing for the researcher, lead with the opinion and findings needing a response,
critical first.

## Respond, edit, and delete

Single reply (put bodies starting with `-` in `--body-file`, or join to `--body` with `=`):

```sh
valency reviews respond --json --version <id> --review <review_id> --finding <finding_id> --response-id <uuid> --status will_address --body-file "$REVIEWS/reply.md"
```

Batch file (`{"version": 1, "responses": [...]}`):

```json
{"version": 1, "responses": [{"response_id": "0d5c6f0e-2b51-4c38-9d4e-6a1f3b7c8e90",
  "review_id": "<review_id>", "finding_id": "weakness-1", "status": "will_address",
  "body": "We will state the variance assumption next to the bound."}]}
```

```sh
valency reviews respond --json --version <id> --batch "$REVIEWS/replies.json"
```

On a retryable batch interruption, rerun the same command with the same file and response ids.
On `failed`, follow the batch's `next` and `who`.

Edit or delete (`--yes` is required on `delete` with `--json`):

```sh
valency reviews edit --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --status addressed --body-file "$REVIEWS/reply.md"
valency reviews delete --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --yes
```

## Mark done

`responses_pending` means acknowledgment is outstanding even when `counts.needs_response` is zero.
Repeat `--seen-review` for every id in `review_ids` (`--undo --yes` clears the mark):

```sh
valency reviews done --json --version <id> --seen-review <review_id> --yes
```

## Recovery gotchas

- **`review_write_uncertain`** (exit 75): Hub's reply was lost. If `response_id_generated` is
  `false`, rerun the same command. If `true` (`retry: false`), rerun with `--response-id` set to
  the error's `response_id` and the same target, review, finding, stance, and reply. For `edit`,
  `delete`, or `done`, read back with `valency reviews show --json` before retrying.
- **`review_target_moved`**: An upload became a version. Check with `--version` and the error's
  `work_version_id` whether the write landed before rerunning with `--version` and the same ids.
- **`review_responses_stale`** / **`review_response_changed`**: Re-read with `valency reviews show --json`
  to inspect the new review or updated `revision` before retrying.
