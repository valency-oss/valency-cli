# Valency's review: wait, read, respond, mark done

Read this when the researcher asked for Valency's review (`review_choice` with
`review_requested: true`), or asks about a review of a paper on Hub. Read
`valency reviews <command> --help` before you first run a command.

## Rules

- **Replies are the researcher's words.** Draft a reply for each finding, show the researcher
  the finding and your draft, and post only what they approve, with the stance they choose. A
  reply may become public with the review once the version is published; replies to requested
  changes stay with the author team. On the unattended path, respond only when the researcher's
  setup asked you to, and never choose `disputed` on your own judgment.
- **Marking done is the researcher's statement** that they read every review and finished
  responding; publishing waits for it. Never run `valency reviews done --yes` without their yes,
  and name with `--seen-review` only reviews they read.
- **Keep the ids.** Give every write an exact target, `--version` (the JSON's
  `target.work_version_id`) or `--submission` for an upload. Keep each response's
  `response_id` and `revision` with the job: a rerun with the same response id replays the post
  instead of posting twice.
- Never edit or delete a response the researcher didn't ask you to change.

## Wait for it

```sh
valency reviews status --json --wait 20m
```

- Exit 0 with `status` `ready`: read it. Keep `target.work_version_id` and `request.id`.
- Exit 1: it won't arrive (`not_requested`, `failed`, `cancelled`, `unavailable`, `unknown`).
  Tell the researcher `message` and `next`, with `review_url`.
- Exit 75 (`status` `incomplete`): `stop.reason` says why. Wait as `next` says, then run
  `valency reviews status --json --wait 20m --version <id> --request <id>` with those ids. After
  about an hour of waiting, give the researcher that command to run later.
- Without `[hub]` in this folder, name the target: `--work <id>` with `submit`'s `work_id`,
  and `--request <id>` with its `review_choice.review_request_id` when set.

## Read it

```sh
valency reviews show --json --version <id>
valency reviews show --json --version <id> --needs-response
valency reviews show --json --version <id> --kind weakness --min-severity major
```

`items` holds each review: its `id`, summary, opinion (`author`) and `findings`. Each finding
has its `id`, `kind`, `severity`, `text`, `evidence`, `suggested_edits`, `answerable`, its
`responses` (each with `id` and, when the researcher may edit it, `revision`) and
`response_state`: `needs_response`, `unanswered`, or the latest stance. `counts` has the totals
and `needs_response`. Filters only choose what is shown; they never change the review.

For the researcher, summarize: the opinion, then the findings that need a response, critical
first. `valency reviews show --version <id>` prints the same for a person; `--full` or
`--finding <id>` adds each finding's text, evidence and responses.

## Respond

One response, once the researcher approved its stance and text:

```sh
valency reviews respond --json --version <id> --review <review_id> --finding <finding_id> --response-id <uuid> --status will_address --body-file reply.md
```

- Stances: `addressed` (the paper changed), `will_address` (a later version will), `clarified`
  (an explanation, no change), `disputed` (the researcher disagrees).
- Make the UUID once per intended reply, and keep it. Without `--response-id` the CLI makes
  one and prints it in `response_id`. Write `reply.md` outside the paper folder.
- `status` `posted` is new; `replayed` means Hub already had it, unchanged.

Several approved responses in one run:

```sh
valency reviews respond --json --version <id> --batch replies.json
```

`replies.json` is `{"version": 1, "responses": [{"response_id", "review_id", "finding_id",
"status", "body"}]}`. Each result's `status` is `posted`, `replayed`, `failed`, `uncertain` or
`not_attempted`. On `failed`, fix that entry as its `error` says; on `uncertain` or exit 75, run
the same command with the same file. Posted entries replay.

## Edit or delete

Take the `revision` from the response in `valency reviews show --json`, or the last receipt:

```sh
valency reviews edit --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --status addressed --body-file reply.md
valency reviews delete --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --yes
```

Delete only on the researcher's yes. `review_response_changed` means it changed since you read
it: read it again and check with the researcher.

## Mark done

When the researcher has read every review and says they are finished:

```sh
valency reviews done --json --version <id> --seen-review <review_id> --yes
```

Repeat `--seen-review` for every id in `review_ids`. `review_responses_stale` means a newer review
arrived: show it to the researcher first. `valency reviews done --json --version <id> --undo --yes`
clears the mark.

## Stop points

- **`review_response_forbidden`**: only the submitter can respond; tell the researcher.
- **`review_responses_closed`**: the version was published or replaced; its reviews are
  read-only.
- **`review_target_moved`**: the upload became a version. Check with `--version` and the error's
  `work_version_id` whether the write landed, then rerun with `--version`, same ids.
- **`review_write_uncertain`** (exit 75): Hub's answer was lost. Run the same command again,
  unchanged.
- **`review_input_required`**, **`review_exact_target_required`** (exit 2): add what the message
  names.
