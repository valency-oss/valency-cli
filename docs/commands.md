# Command reference

All commands accept `--json` and `-h` (`--help`). The top-level `valency` command also accepts `-V` (`--version`).

## Global options

| Flag | Description |
| --- | --- |
| `--json` | Write one JSON object to stdout. Human-readable progress and errors still go to stderr. |
| `-h`, `--help` | Print help text for the command. |
| `-V`, `--version` | Print the `valency` version. Supported on the top-level `valency` command only. |

Commands that operate on a paper folder (`init`, `authors`, `submit`, `status`, `versions`, and `reviews` except its upload commands) accept an optional `[DIR]` argument at the end. When `DIR` is provided, `valency` runs as if started in `DIR`. File flags such as `--answers FILE`, `authors import FILE`, `reviews respond --body-file FILE` and `reviews respond --batch FILE` still resolve relative to your current working directory.

---

## `valency init`

Ask the submission questions, validate answers with Hub, and write `valency.toml`. In a Git repository, it also adds `valency.toml` to the folder's `.gitignore`. [Why, and how to commit it anyway](valency-toml.md#git)

```sh
valency init [OPTIONS] [DIR]
```

### Options

| Flag | Description |
| --- | --- |
| `--answers <FILE\|->` | Read answers as JSON from `FILE`, or from stdin with `-`, instead of asking interactively. |
| `--yes` | Overwrite an existing `valency.toml` without prompting. Preserves the `[hub]` table. |
| `--questions` | Print Hub reference lists, your author draft, paper candidates, and review/DOI choices without writing any files. Conflicts with `--answers` and `--yes`. |
| `--pdf <FILE>` | With `--questions`, draft authors as if `FILE` (a path inside `DIR`) is the paper. Conflicts with `--tex`. |
| `--tex <FILE>` | With `--questions`, draft authors from `FILE` (a path inside `DIR`) as the LaTeX main file. |

### Behavior

- Without `--answers`, `valency init` runs an interactive interview at a terminal.
- If Hub rejects answers during an interactive run, `valency init` saves them to `.valency-answers.json` in the folder. Running `valency init --answers .valency-answers.json` removes that file once `valency.toml` is written.
- `valency init` adds confirmed authors to your local author book (`~/.config/valency/authors.json` on macOS and Linux, `%APPDATA%\valency\authors.json` on Windows).
- The interview asks for the Valency review and DOI (`review_choice`). It suggests a review and a DOI, or the choice in the `valency.toml` it replaces. With `--answers`, `valency.toml` gets `review_choice` only when the answers include it.
- With `--questions --json`, `valency init` outputs `{"reference": {...}, "draft": {...}, "paper": {...}, "review_choice": {"options": [...], "suggested": "..."}}`. `suggested` is the choice in the existing `valency.toml`, or `review_and_doi`.
- When a PDF could be the paper beside the LaTeX main file (see [A PDF beside the LaTeX source](valency-toml.md#a-pdf-beside-the-latex-source)), the interview asks which file is the paper, with the PDFs first and one selected (prefer submitting PDFs over LaTeX files where possible), then the LaTeX main file, then "Another file…" for a path. It drafts the author list from the LaTeX main file even when you choose an offered PDF. With `--questions --json`, `paper.candidates` lists the offered PDFs first, a single one with `"recommended": true`, and `paper.ambiguous` is `true`. It describes the folder even after selection. Ask only when `paper.needs_choice` is true. Copy the selected `pdf` or `tex` from `paper.chosen` into the answers. `--pdf` naming an offered PDF drafts the authors from the main file.
- A re-run keeps `stale_pdf` from the `valency.toml` it replaces.

---

## `valency authors`

Prepare, import, or inspect the `[[authors]]` byline in `valency.toml` independently of `valency init`.

### `valency authors draft`

Extract authors from LaTeX files via Hub and save them to `valency.toml`. Requires `VALENCY_TOKEN`.

```sh
valency authors draft [--yes] [DIR]
```

### `valency authors import`

Import a JSON array of authors or `{"authors": [...]}` into `valency.toml`. Works offline without a token.

```sh
valency authors import <FILE|-> [--yes] [DIR]
```

Pass `-` to read from stdin. The author object format matches `valency init --answers`.

### `valency authors show`

Print the saved `[[authors]]` list from `valency.toml`. Works offline without a token.

```sh
valency authors show [DIR]
```

### Options and behavior

- `--yes` replaces an existing `[[authors]]` list without asking.
- `draft` and `import` replace only `[[authors]]` and preserve all other fields, comments, and `[hub]` in `valency.toml`.
- With `--json`, all three subcommands print `{"authors": [...], "written": true|false, "path": "valency.toml"}`.

---

## `valency submit`

Pack the paper folder, upload it to Hub, save answers from `valency.toml`, and finalize an unpublished draft.

```sh
valency submit [OPTIONS] [DIR]
```

### Options

| Flag | Description |
| --- | --- |
| `--dry-run` | List packed files and archive SHA-256, validate `valency.toml` with Hub, and print what `submit` would do. Writes and uploads nothing. Conflicts with `--wait` and `--yes`. |
| `--wait <DURATION>` | Stop after `DURATION` (for example `90s` or `10m`) and exit `75`. Run `valency submit` again to continue. |
| `--yes` | Answer yes when `submit` asks before sending a new version, finishing a submission waiting in review on Hub, or resubmitting a removed work as a new paper. Never answers Hub's duplicate question. |
| `--work <WORK_ID>` | Submit as a new version of `WORK_ID` when `valency.toml` has no `[hub]` table. Exits `2` (`work_mismatch`) if `[hub]` names a different work. Never falls back to a new paper. |
| `--answer-duplicate <ANSWER>` | Answer Hub's possible-duplicate prompt: `new-version`, `different-work`, or `request-work`. Requires `--duplicate-work`. Conflicts with `--dry-run`. |
| `--duplicate-work <WORK_ID>` | Work ID of the matched paper (`match.work.id`). Ensures the duplicate answer applies only to that match. Requires `--answer-duplicate`. |
| `--duplicate-note <TEXT>` | With `different-work`, explain how the paper differs. With `request-work`, send a note to Valency staff. Requires `--answer-duplicate`. |
| `--duplicate-author <N>` | With `request-work`, identify which byline position you are on the matched paper. Requires `--answer-duplicate`. |
| `--pdf <FILE>` | Send only `FILE` (path inside `DIR`) as the paper, even if listed in `.gitignore` or `.hubignore`. Overrides `pdf` and `tex` in `valency.toml`. Conflicts with `--tex`. |
| `--tex <FILE>` | Send the folder and instruct Hub to read `FILE` (path inside `DIR`) as the LaTeX main file. Overrides `pdf` and `tex` in `valency.toml`. |
| `--review-choice <CHOICE>` | Ask Hub for a Valency review and a DOI (`review_and_doi`), a review only (`review_only`), or `neither`, for this run only. Replaces `review_choice` in `valency.toml` for this run and does not write `valency.toml`. `--dry-run` takes it too. Any other value exits `2` before contacting Hub. |
| `--stale-pdf <WHAT>` | What to do when the PDF to send is older than a `.tex` file in the folder: `ask`, `allow`, `use_latex`, or `stop`. Replaces `stale_pdf` in `valency.toml` and in your config file for this run, and does not write `valency.toml`. See [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source). |
| `--version-note <TEXT>` | Version notes (what changed) for this run, shown with the version on Hub. Replaces `version_notes` in `valency.toml` for this run only and does not write `valency.toml`. Applies to any version, including the first. With `--dry-run`, Hub checks it with the other answers. Exits `1` (`answers_invalid`) before contacting Hub if it is empty after trimming or longer than 2000 characters. |

### Which file is the paper

With no `pdf` or `tex` in `valency.toml` and no `--pdf` or `--tex`, a folder needs your choice when a PDF could be the paper beside the LaTeX main file, or when it has several PDFs and no `.tex` file (see [A PDF beside the LaTeX source](valency-toml.md#a-pdf-beside-the-latex-source)). At a terminal, without `--yes` or `--json`, `submit` asks which file is the paper, with a PDF selected, and "Another file…" for a path. It saves the answer as `pdf` or `tex` in `valency.toml`. Any other run stops with exit `2` and `paper_choice_needed` before it contacts Hub. Its `--json` error lists every candidate in `candidates`, PDFs first; a single offered PDF has `"recommended": true`.

When the PDF it would send is older than a `.tex` file in the folder, `stale_pdf` decides whether `submit` asks (sending the PDF is selected; it can also stop so you can rebuild), sends the LaTeX source, stops with exit `2` and `pdf_stale`, or sends the PDF anyway. `--pdf FILE` skips this check. See [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source).

A `config.toml` with a value valency doesn't know stops `submit` with exit `1` and `config_invalid`.

### Review and DOI choice

After it saves the answers and before it finalizes, `valency submit` sends the review choice to Hub, once per run. Hub decides what it can grant, and `submit` reports what Hub saved. The choice comes from the first of these that has one:

1. `--review-choice`, for this run only.
2. `review_choice` in `valency.toml`.
3. A question at a terminal. When stdin, stdout and stderr are terminals and there is no `--yes` and no `--json`, `submit` asks once, with the same choices as `valency init`. It asks before it uploads, or, for an upload an earlier run started, before it saves the answers. It saves the answer as `review_choice` in `valency.toml` and keeps the rest of the file as it is, so later runs don't ask. Esc or Ctrl-C at the question stops the run with exit `75` before anything is sent.

With none of these, `submit` sends nothing and says that the upload's choice on Hub stays as it is. An unchanged folder, an upload that is already finalized, and `--dry-run` send nothing and never ask.

Finalizing closes the upload to the choice, so `submit` stops before it finalizes when Hub doesn't confirm the choice. The upload stays open on Hub:

| Hub's answer | What `submit` does |
| --- | --- |
| `review_limit_reached` | At a terminal, without `--yes` or `--json`, `submit` shows Hub's refusal with `next_review_at` and asks "Finalize now without a Valency review?" (default no). Yes finalizes without sending the choice again; Hub saved nothing from the refused request, and `valency.toml` keeps its choice. No, and any run that can't ask, exits `1`. The error has Hub's `next_review_at` and the upload's `review_url`. Run `submit` again after that time, or run it now with `--review-choice neither` to finalize without a review. |
| No answer, or a 5xx error | Exits `75` with `status: "incomplete"` and `reason: "review_choice_unconfirmed"`. Run the same command again; it sends the same choice to the same upload. |
| `404`, and the upload is finalized | Exits `0` and says that this run couldn't confirm the choice. `review_choice` is `null`. |
| `404`, and the upload is not finalized or failed | Exits `1` with `review_choice_unavailable`, for example from a Hub that doesn't take the choice from the CLI yet. |
| `404`, and the upload is gone | Exits `1` with `hub_pointer_not_found`. |

### JSON output

With `--json`, `valency submit` prints one object on stdout:

- `status`: `"finalized"`, `"unchanged"`, `"failed"`, or `"incomplete"`.
- `finalized`: includes `review_url`, `work_id`, `submission_id`, `finalized_by`, and `review_choice`. `review_choice` is what Hub saved on the upload, `{"review_requested": bool, "doi_requested": bool, "review_request_id": string | null, "source": "flag" | "valency_toml"}`, or `null` when this run confirmed no choice. `review_request_id` is `null` until Hub starts the review (for example while a PDF's full render is still `processing`); `valency reviews status --json` resolves `target.work_version_id` and `request.id` from `[hub].work`. `source` says where the choice came from; a `--json` run never asks, so it is never `"prompt"` there.
- `unchanged`: includes `title` and `linked: true` when Hub already held the same files as one of your papers and linked the folder to it.
- `failed` and `incomplete`: include `next`, `retry`, and `who` alongside `status` (plus `review_url` when available). `failed` also includes a `failure` object.
- With `--dry-run --json`: `status` is `"ready"`, with `archive` (`sha256`, `size`, `files`, `skipped`), `plan` (action, confirmation flag, message), `paper` (`format`, `main_file`, `chosen_by`, `applies`, `warnings`, `proposed`, `stale`), and `review_choice` (`choice`, `source`, `applies`, `message`). `source` is `"flag"`, `"valency_toml"`, or `null` when there is no choice; a dry run never asks. `review_choice.applies` is `true` when there is a choice and the plan sends the answers. `paper.proposed` is `{"pdfs", "recommended", "tex", "message"}` when `submit` would ask which file is the paper, or `null`. `paper.stale` is `{"pdf", "newer_tex", "setting", "setting_from", "message"}` when the PDF is older than its source, or `null`; `setting_from` is `"flag"`, `"valency_toml"`, `"config"`, or `"default"`. With `stale_pdf` set to `use_latex`, the dry run lists the folder that `submit` would send instead.

---

## `valency status`

Check where the folder's paper stands on Hub using read-only GET requests. Writes nothing.

```sh
valency status [OPTIONS] [DIR]
```

### Options

| Flag | Description |
| --- | --- |
| `--work <WORK_ID>` | Query `WORK_ID` directly and ignore `[hub]` in `valency.toml`. |

### Behavior and JSON output

- If `valency.toml` has no `[hub]` table and `--work` is not passed, `valency status` reports `not_submitted` offline without needing a token.
- Before upload, it names the local manuscript and suggests `valency submit --dry-run` when the answers are saved. In a fresh folder it suggests `valency init`. If several files could be the paper, `init` lets you choose one.
- Exits `0` whenever Hub responds. Exits `1` (`hub_pointer_not_found`) if Hub does not recognize the `[hub]` pointer.
- With `--json`, prints `{"status", "message", "submission_id", "review_url", "work_id", "title"}` with `null` for fields that do not apply.
- Possible `status` values: `not_submitted`, `waiting_for_upload`, `processing`, `in_review`, `waiting_for_approval`, `failed`, `on_hub`, `removed`, `unknown`.
- `on_hub` means the paper is on Hub with no new version in progress (either waiting for approval or published). `failed` adds `failure`, `next`, `retry`, and `who`.
- For `on_hub`, `review_url` links to the author's management page for the work. If Hub cannot supply its browser origin, the status is still returned and the link is `null`.

---

## `valency versions`

```text
valency versions [DIR] [--work WORK_KEY] [--json]
```

List the versions of one paper that your account can see, newest first by creation time. Run it in the paper folder to use `[hub].work` from `valency.toml`, or give a work UUID or Hub identifier from any directory.

```sh
valency versions
valency versions --work W_7h3pd2qa
valency versions --work W_7h3pd2qa --json
```

A versioned key such as `W_7h3pd2qa_v2` also lists the whole visible history. Copy the version UUID from any row into `valency reviews show --version <UUID>` to read that round of feedback. Drafts have no version number. A replaced draft stays available to its author team for reading. An upload still being processed has no version yet.

The JSON object has `work_id` and a `versions` array. Each entry includes:

| Fields | Meaning |
| --- | --- |
| `work_version_id`, `version_number`, `lifecycle` | Exact UUID, number (null for drafts), and state, such as `draft`, `replaced`, `published` or `retracted`. |
| `created_at`, `published_at`, `version_notes` | Creation time, publication time if published, and the author's notes if supplied. |
| `review_status`, `review_ids` | Status as in `reviews status` and the visible review IDs. Use `reviews show` for the findings. |
| `responses_pending` | Whether Hub still needs the author's acknowledgment. Null if you're outside the author team or there are no visible reviews. Individual findings can remain unanswered after acknowledgment. |

## `valency reviews`

Wait for Valency's review of a paper, read and filter it, and send the researcher's responses. Or [upload reviews of your own](#reviews-upload) to a collection.

```sh
valency reviews status  [DIR] [TARGET] [--request REQUEST_ID] [--wait DURATION]
valency reviews request [DIR] [TARGET] [--wait DURATION]
valency reviews show    [DIR] [TARGET] [--request REQUEST_ID] [--wait DURATION] [FILTERS] [--full]
valency reviews respond [DIR] [TARGET] [FILTERS]
valency reviews respond [DIR] EXACT_TARGET --review REVIEW_ID --finding FINDING_ID [--response-id UUID] --status STANCE (--body TEXT | --body-file FILE|-)
valency reviews respond [DIR] EXACT_TARGET --batch FILE|-
valency reviews edit    [DIR] [TARGET] [--review REVIEW_ID --response RESPONSE_ID --if-revision REVISION] [--status STANCE] [--body TEXT | --body-file FILE|-]
valency reviews delete  [DIR] [TARGET] [--review REVIEW_ID --response RESPONSE_ID --if-revision REVISION] [--yes]
valency reviews done    [DIR] [TARGET] [--seen-review REVIEW_ID]... [--yes]
valency reviews done    [DIR] [TARGET] --undo [--yes]
valency reviews upload  PATH... --collection ID_OR_URL
valency reviews uploads --collection ID_OR_URL
valency reviews remove-upload UPLOAD_ID [--yes]
```

### Targets

| Flag | Target |
| --- | --- |
| (none) | `valency.toml`'s `[hub]` table: its open upload (`submission`), or else its paper (`work`). A `[hub]` submission Hub no longer has fails with `hub_pointer_not_found` and suggests `--work`. |
| `--work <WORK_KEY>` | A paper by its UUID or Hub identifier: `W_7h3pd2qa` is its newest draft you can see, `W_7h3pd2qa_v2` its version 2. |
| `--version <WORK_VERSION_ID>` | One exact version, identified by `target.work_version_id` when resolved. |
| `--submission <SUBMISSION_ID>` | An upload. Reads follow it into the version it became once finalized; writes to a finalized upload fail with `review_target_moved`. |

`EXACT_TARGET` is `--version` or `--submission`. Every response, or done mark, sent without a terminal needs one (`review_exact_target_required`), so a repeated command can't reach a newer draft.

### `reviews status` and `reviews show`

Both read with GETs only. Without `--wait` they read once and exit `0` whatever the review's state. With `--wait DURATION` (`20m` is a good value) they check every 5 seconds for the first 5 minutes and every 30 seconds after, with up to a second of jitter, and exit:

| Exit | When |
| --- | --- |
| `0` | `ready`. For `reviews status`, `next` gives a `reviews show` command pinned to the observed target and request when available. |
| `1` | `not_requested`, `failed`, `cancelled`, `unavailable` or `unknown`: it won't arrive. |
| `75` | `incomplete`: stopped at the `--wait` limit, on Ctrl-C, or because Hub was rate limiting or unavailable for a minute. Follow `next` and `who`. If `retry` is false, resolve the blocker first. Once `target.work_version_id` names a version, pass it as `--version`, and `--request` with `request.id` when there is one, in place of the target flags; until then, and when `target` is `null`, keep the same target flags, such as `--submission` for an upload. |

`--wait 0` checks once. A wait pins the exact version and the review request it first sees, so a newer draft or request can't end it. `status` values: `not_requested`, `awaiting_upload`, `awaiting_parse`, `awaiting_request`, `requested`, `sent`, `running`, `delivering`, `ready`, `failed`, `cancelled`, `unavailable`, `unknown`.

`reviews show` prints the reviews to stdout: each review's id, referee, opinion and summary, then its findings grouped as strengths, weaknesses, questions, requested changes and comments, critical first. Each line has the finding id, severity, where its responses stand (`NEEDS RESPONSE` or the latest stance) and the title. `--full`, or `--finding ID`, adds the text, tags, probability, evidence, suggested edits and every response with its id and revision. Colour is used only when stdout is a terminal, `TERM` isn't `dumb` and `NO_COLOR` is unset.

| Filter | Matches |
| --- | --- |
| `--review <REVIEW_ID>` | Findings of that review. |
| `--finding <FINDING_ID>` | That finding, shown in full. |
| `--kind <KIND>` | `strength`, `weakness`, `question`, `change`, `comment`. |
| `--severity <LEVEL>` | `critical`, `major`, `minor`, `trivial`, `info`, or `none` for no severity. |
| `--min-severity <LEVEL>` | That level or above. Leaves out findings with no severity or an unfamiliar one. Conflicts with `--severity`. |
| `--response-state <STATE>` | `needs_response`, `unanswered`, `responded`, `addressed`, `will_address`, `clarified`, `disputed`. |
| `--needs-response` | `--response-state needs_response`: a weakness, question or requested change with no response, on a review that takes responses, seen by the author team. |

Repeat a flag for alternatives; different flags must all match. `--kind`, `--severity` and `--response-state` also take values joined with commas; `--review` and `--finding` take one id each time. `--review` and `--finding` must name ids the target shows (`review_selection_invalid`, exit `2`). Filters never change the status or the done mark.

With `--json`, both print one object with these keys, always:

| Key | Value |
| --- | --- |
| `status`, `message` | The state above, or `incomplete`. |
| `target` | `{"kind": "upload"\|"version", "lifecycle": "upload"\|"draft"\|"published"\|"retracted"\|"replaced", "submission_id", "work_id", "work_version_id", "version_number"}`, or `null` when `status` is `incomplete` and Hub was never read. |
| `title`, `review_url`, `author_team` | As Hub reports them. |
| `pre_request` | `{"status", "requested_at"}`: Hub's preparation before it made the request, or `null` when `status` is `incomplete` and Hub was never read. |
| `request` | `{"id", "status", "review_id", "failure_kind", "requested_at", "sent_at", "finished_at"}` or `null`. |
| `review_ids` | Every review the caller can see, oldest first. |
| `responses_done`, `responses_pending` | The done mark, `{"done_at", "done_by", "covers_latest"}` or `null`, and whether publishing waits for one. |
| `valency_review` | `{"again", "available", "unavailable_reason", "next_review_at"}` describing eligibility to request a Valency review on an open upload or live draft (check `available` before requesting; `unavailable_reason` and `next_review_at` explain when it is `false`), or `null` when a review is already waiting, on its way, or delivered, on a closed version, or off the author team. |
| `items` | `null` for `status`. For `show`, each review with only the findings the filters keep, each whole, with `response_state` and `responses` (each response carries `id` and `revision`). |
| `counts` | `{"reviews_total", "reviews_shown", "findings_total", "findings_shown", "needs_response", "needs_response_shown"}` for `show` (`needs_response` is across all visible reviews; `needs_response_shown` matches the filters). |
| `filters` | The filters, normalized, for `show`. |
| `stop` | `{"reason": "wait_expired"\|"interrupted"\|"rate_limited"\|"hub_unavailable", "last_status", "retry_after_seconds"}` when `status` is `incomplete`, else `null`. |
| `next`, `retry`, `who` | As for errors; `next` is `null` once there's nothing more to do. |

### `reviews request`

Ensures a Valency review is requested for the target. Without a target flag, it resolves `valency.toml`'s `[hub]` table to the current open upload or finalized draft; `--work` resolves the paper's latest draft; `--version` or `--submission` calls that exact target directly. On an open upload, any saved DOI preference is preserved.

It is safe to repeat: Hub answers `201` (`status: "requested"`) when a new review request is created, `200` (`status: "existing"`) when an active or delivered Valency review is already on the target, or `200` (`status: "awaiting_parse"`) while parsing finishes. Hub enforces the submitting-author check (`review_not_author`), closed-target lifecycle (`review_request_closed`), weekly review limit (`review_limit_reached`), and 24-hour failed-attempt cap (`review_retry_limit_reached`); limit refusals include `next_review_at` when known, and callers can check availability later with `valency reviews status` when it is omitted.

With `--wait DURATION`, `reviews request` waits for the review after requesting it and prints the same status output and exit codes as `reviews status --wait`. Without `--wait`, `--json` prints `{"status", "message", "target", "request", "review_url", "next", "retry", "who"}`.

### Writing

At a terminal without `--json`, the write commands ask for whatever the flags leave out and show what they will send first. Once `respond` has a response flag (`--status`, `--body`, `--body-file` or `--response-id`), or `delete` or `done` has `--yes`, every input is a flag. `reviews respond` with no response flags walks the findings that need a response: for each it asks the stance, then the reply, which ends with `.send` on a line of its own (`.cancel` goes back; `..send` and `..cancel` type those lines). It shows the reply and who can see it, and posts it once you agree. At the end, when every finding that asks for a response has one, it offers to mark the responses done.

Without a terminal, give every input as a flag:

| Command | Needs |
| --- | --- |
| `respond` | An exact target, `--review`, `--finding`, `--status` and `--body` or `--body-file`. `--response-id` is optional: without it a UUID is made and printed. Sending the same id again replays the post (`status: "replayed"`). The walk's other filters, such as `--kind` or `--needs-response`, exit `2` here. |
| `respond --batch FILE\|-` | An exact target and a file such as `{"version": 1, "responses": [{"response_id": "0d5c6f0e-2b51-4c38-9d4e-6a1f3b7c8e90", "review_id": "<REVIEW_ID>", "finding_id": "weakness-1", "status": "will_address", "body": "<reply>"}]}`: 1 to 100 entries, distinct response ids, at most 12 MiB. Every entry is checked before the first is sent. |
| `edit` | An exact target, `--review`, `--response`, `--if-revision` and `--status`, a body, or both. |
| `delete` | An exact target, `--review`, `--response`, `--if-revision` and `--yes`. |
| `done` | An exact target, a `--seen-review` for each review the researcher read, and `--yes`. Hub accepts the acknowledgment even when findings remain unanswered. `--undo --yes` clears the mark. |

With `--json`, nothing is asked even at a terminal, so `delete` and `done` need `--yes` there too (`confirmation_needed`, exit `2`, otherwise). A revision may start with `-`.

Stances are `addressed`, `will_address`, `clarified` and `disputed`. A reply is Markdown with TeX, 1 to 10,000 characters; `--body-file` drops one final line break. `--body` never takes a value that starts with `-`, so a missing reply can't post the next flag: give such a reply as `--body=-TEXT` or in a file. Any finding can be answered, but Hub's web page shows replies on weaknesses, questions and requested changes only. Replies to requested changes stay with the author team; others may show with the review once the version is published.

With `--json`, `respond`, `edit`, `delete` and `done` print `{"status", "target", "review_id", "response_id", "response", "responses_done", "next", "retry", "who"}`, with `status` `posted`, `replayed`, `edited`, `unchanged`, `deleted`, `marked_done` or `cleared_done`. `respond --batch` prints `{"status": "complete"|"failed"|"incomplete", "target", "results", "retry_after_seconds", "next", "retry", "who"}`, where each result is `{"index", "review_id", "finding_id", "response_id", "status", "response", "error"}` and its `status` is `posted`, `replayed`, `failed`, `uncertain` or `not_attempted`. A batch stops at the first entry that isn't posted, and its exit, `next`, `retry` and `who` follow that entry's error: a rate limit is `incomplete` (exit `75`, with Hub's `retry_after_seconds` when it gave one), and a permission refusal is the researcher's. Running it again with the same file replays what Hub already has.

Exit codes: `2` for a missing flag (`review_input_required`), an input Hub won't take (`review_input_invalid`), an id the target doesn't show (`review_selection_invalid`), a loose target (`review_exact_target_required`) or a missing `--yes` (`confirmation_needed`). `1` for Hub's refusals, such as `review_response_changed` (a stale `--if-revision`), `review_responses_closed`, `review_responses_stale` or `review_target_moved`. `75` for Ctrl-C or a no before sending (`interrupted`), a rate limit, or a write whose answer was lost, also on Ctrl-C while it was out (`review_write_uncertain`). The error names the target, `review_id`, `response_id` and, for a post, `finding_id`, `response_status` and `response_id_generated`, never the reply:

| Lost write | What to do |
| --- | --- |
| A post with `--response-id`, or a `--batch` entry | Run the same command again, unchanged (`retry: true`): the same response id replays the post instead of posting it twice. |
| A post whose id was made up (`response_id_generated: true`) | Run it again with `--response-id` set to the error's `response_id`, the same target, `--review`, `--finding`, `--status` and reply (`retry: false`). Running it unchanged would make a new id and could post twice. |
| An edit, delete or done mark | Read the target with `valency reviews show --json` first, and run the command again only if the change didn't land (`retry: false`). |

### `reviews upload`

Upload OCRS 0.9.3 reviews to one of your collections. Uploading reviews needs approval from Valency. To ask for access, email support@valency.io. You also need to be the collection's owner, a manager or an editor. Only the people named on the collection can read what you upload.

```sh
valency reviews upload review.json --collection https://hub.valency.io/saved/COLLECTION_ID
valency reviews upload ./reviews --collection COLLECTION_ID
```

- **`PATH`** is a review file or a folder. A folder sends its own `.json` files in name order, without its subfolders or hidden files.
- **`--collection`** is the collection's ID, or the address of its page: `/saved/ID`, or `/collections/ID` when it's published. An address that ends in a name, such as `/collections/reading-group`, has no ID in it.
- **Each file** is one review, in UTF-8, of at most 1,000,000 bytes. It names its paper by arXiv ID, DOI or Valency ID, and the paper must be in the collection. Hub checks each file, and a refused file doesn't stop the others.

One file prints the paper's title and the review's address:

```text
Uploaded the review of "On the retry storms of small services" to "Reading group".
https://hub.valency.io/publish/review/W_6r533gdt_v1?view=uploaded

Upload 8b1e6f0a-2c4d-4e8f-9a1b-3c5d7e9f1a2b stored 1 review. To take it back: valency reviews remove-upload 8b1e6f0a-2c4d-4e8f-9a1b-3c5d7e9f1a2b
```

Several files print the counts, then each refused file and why:

```text
2 uploaded, 0 already there, 1 refused
  refused  reviews/bad.json   $.findings.weaknesses[0]: Not a valid OCRS 0.9.3 review: 'text' is a required property
```

| Exit | When |
| --- | --- |
| `0` | Every file is in the collection. |
| `1` | At least one file was refused, which includes a file that can't be opened, or Hub refused the upload: `review_upload_not_granted`, `collection_edit_required` or `collection_not_found`. Hub checks these before any file is sent. If one of them stops being true partway, `status` is `incomplete` and `retry` is false. Also when Hub can't be reached to start the upload, with `retry` true. |
| `2` | A `PATH` doesn't exist, or a folder can't be read or has no `.json` files (`review_input_invalid`). |
| `75` | Stopped partway, on Ctrl-C, or because Hub was rate limiting or couldn't be reached. Run the same command again. Hub stores a file once in a collection, so it continues where it stopped. The new run is a new upload with its own ID. |

With `--json`, it prints one object:

| Key | Value |
| --- | --- |
| `status`, `message` | `uploaded`, `some_refused` or `incomplete`. |
| `upload_id`, `remove_command` | This run's upload, and the command that takes back what it stored, or `null` when it stored nothing new. |
| `collection` | `{"id", "name"}`. |
| `counts` | `{"stored", "already_uploaded", "refused", "not_confirmed"}`. `not_confirmed` is a file that wasn't sent, or whose answer was lost. |
| `files` | One for each file: `{"file", "outcome", "review", "error"}`. `outcome` is a key of `counts`. `review` is `{"id", "paper_title", "url"}` or `null`. `error` is `{"code", "message", "path"}` or `null`, where `path` is the place in the file. |
| `stop` | `{"reason", "message"}` when `status` is `incomplete`, else `null`. |
| `next`, `retry`, `who` | As for errors. `next` is `null` when there's nothing more to do. |

### `reviews uploads`

List the newest 200 uploads that hold a review in a collection, newest first. The collection's owner, managers and editors can list them.

```text
Uploads to "Reading group", newest first
  8b1e6f0a-2c4d-4e8f-9a1b-3c5d7e9f1a2b  2027-01-05 10:00 UTC  2 reviews, by you
```

With `--json`, it prints `{"status": "listed", "message", "collection", "uploads", "next", "retry", "who"}`. Each of `uploads` is `{"upload_id", "created_at", "reviews", "uploaded_by_you"}`. `collection.name` is `null` when there are no uploads.

### `reviews remove-upload`

Remove an upload and every review it stored. This can't be undone. A paper's other reviews, and those of other uploads, stay. Whoever made the upload can remove it, and so can the collection's owner and managers.

The command first says what goes, and asks: `This removes the whole upload from "Reading group": 2 reviews, and any added before you answer. This cannot be undone. Continue?` `--yes` answers yes. Without a terminal, or with `--json`, it needs `--yes`. Without it, the command removes nothing and exits `2` with `confirmation_needed`, whose `message` is the question.

With `--json`, it prints `{"status": "removed", "message", "upload_id", "collection", "reviews", "next", "retry", "who"}`, where `reviews` is how many were removed.

| Exit | When |
| --- | --- |
| `1` | There's no such upload, or you can't remove it (`review_upload_not_found`). |
| `75` | You answered no or pressed Ctrl-C before anything was removed (`interrupted`), or Hub's answer was lost (`review_upload_removal_unconfirmed`). It's safe to run the same command again: `review_upload_not_found` then means that the upload was removed. |

---

## `valency skill`

Print or install the embedded agent skills. Sends nothing to Hub.

| Skill | Use |
| --- | --- |
| `valency` | Submit a paper or a new version, and wait for, read and respond to its review. |
| `valency-review-loop` | Repeat the review: check each finding, revise the paper, reply and resubmit until nothing major is left, then ask about publishing. It uses the `valency` skill. |

`valency skill` prints every file: the `valency` skill's `SKILL.md`, then each other file after a `<!-- path -->` line. With `--json`, it prints one object whose `files` maps each path to its text. Paths in the `valency` skill are relative to its folder; the other skill's start with `valency-review-loop/`.

```sh
valency skill
valency skill install [--project | --global]
```

| Flag | Description |
| --- | --- |
| `--project` | Install both skills into `.agents/skills` and `.claude/skills` in the current folder. This is the default. Conflicts with `--global`. |
| `--global` | Install both skills into `~/.agents/skills` and `~/.claude/skills`. |

The `curl` and PowerShell installers and `valency upgrade` install both skills into your home folder, as `--global` does, except that they leave a skill of the same name that `valency` didn't install. Set `VALENCY_NO_SKILLS=1` to skip this.

Running `valency skill install` again overwrites the folders `valency` and `valency-review-loop` with the copies embedded in your current `valency` version. Other skills stay as they are.

---

## `valency upgrade`

Update `valency` to the latest stable GitHub release using the installer recorded in its install receipt. Sends nothing to Hub.

```sh
valency upgrade [--json]
```

- Updates only to stable releases. Never moves to a release candidate.
- Updates the agent skills in `~/.agents/skills` and `~/.claude/skills` too, unless `VALENCY_NO_SKILLS=1` is set.
- Updates only a copy that the `curl` or PowerShell installer installed. For a copy that a package manager installed, it fails with `upgrade_unavailable` and names the command to run instead. The same command is in the JSON error's `next` field.

  | Installed by | Command it names |
  | --- | --- |
  | Homebrew | `brew upgrade valency` |
  | `uv tool install` | `uv tool upgrade valency` |
  | `pipx install` | `pipx upgrade valency` |
  | `uvx valency` | `uvx valency@latest` |
  | `uv pip install` | `uv pip install --upgrade valency` |
  | `pip install` | `python -m pip install --upgrade valency` |
  | Nix | `nix profile upgrade valency-cli`, or an update to the flake or Home Manager configuration that installs it |

  A package-manager copy never runs the daily update check or offers an update after Hub refuses an old version. The package manager decides when to update.
- On Windows, leaves the previous binary beside the new one as `valency.exe.old`.
- With `--json`, prints `{"current": "0.1.0", "latest": "0.2.0", "updated": true}`.
- Exits `1` on `upgrade_unavailable`, `no_stable_release`, `update_check_failed`, or `update_failed`. Never exits `75`.

---

## Environment variables

On the default Hub, open [Settings > Access tokens](https://hub.valency.io/settings#access-tokens). If you use a custom `VALENCY_HUB_URL`, open **Settings > Access tokens** on that Hub instead. Set `VALENCY_TOKEN` to a token with **Submit papers** enabled.

To check access, run `valency init --questions --json` in an empty folder. It writes nothing. In a paper folder it may send LaTeX excerpts to Hub to draft the author list.

| Variable | Description |
| --- | --- |
| `VALENCY_TOKEN` | Personal access token with **Submit papers** enabled. Required for Hub commands. |
| `VALENCY_HUB_URL` | Base URL for Hub. Defaults to `https://hub.valency.io`. |
| `VALENCY_NO_UPDATE_CHECK` | Set to any non-empty value to disable the daily update check. |
| `CI`, `BUILD_NUMBER`, `RUN_ID` | When any of these is non-empty, disables the daily update check. (The check is also skipped when stdin, stdout, or stderr is not a terminal, or with `--json` or `--yes`.) |
| `VALENCY_INSTALL_DIR` | Target folder used by the install script. |
| `VALENCY_NO_MODIFY_PATH` | Set to `1` during installation to leave shell profiles unchanged. |
| `VALENCY_NO_SKILLS` | Set to `1` while installing or upgrading to leave `~/.agents/skills` and `~/.claude/skills` unchanged. |
| `NO_COLOR` | When present with any value, disables ANSI color output. |
| `TERM` | Set to `dumb` to disable banners and terminal animations. |

---

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. Submission finalized, unchanged, dry run passed, status read, the review ready, or every review uploaded. |
| `1` | Failure. Check the error message or JSON `error.code`. |
| `2` | Usage error. Covers invalid flags, `dir_invalid`, `paper_file_invalid`, `archive_empty`, `work_mismatch`, `duplicate_answer_invalid`, `versions_target_missing`, the `reviews` input errors (`review_target_missing`, `review_exact_target_required`, `review_input_required`, `review_input_invalid`, `review_selection_invalid`), and prompts that require a terminal (`not_a_terminal`, `valency_toml_exists`, `confirmation_needed`). |
| `75` | Unfinished (`EX_TEMPFAIL`). Triggered by `--wait`, Ctrl-C, a Hub rate limit or outage, an unconfirmed review choice, a review write whose answer was lost, a review upload that stopped partway, or an inline CLI update at a terminal. Follow `next` and `who`. Repeat unchanged only when `retry` is true. A lost reply may require reusing the returned response ID. |
| `141` | Downstream pipe closed early (for example when piped to `head`). |

## JSON error contract

With `--json`, command failures print `{"error": {...}}` to stdout (invalid CLI flags print only their reason to stderr):

| Field | Type | Description |
| --- | --- | --- |
| `code` | string | Stable error identifier (for example `cli_token_invalid` or `confirmation_needed`). |
| `message` | string | Human-readable explanation of what failed. |
| `next` | string | Concrete next step to resolve the error. |
| `retry` | boolean | `true` when running the exact same command again can succeed. |
| `who` | string | `"researcher"` when only a human can perform the next step (token, permissions, files, or confirmation). Otherwise `"agent"`. |
