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
  `response_id` and `revision`: a rerun with the same response id replays the post.
- **Keep review files out of the paper folder.** Saved reviews, `reply.md` and `replies.json`
  go in a new private folder: `mktemp -d "${TMPDIR:-/tmp}/valency-reviews.XXXXXX"` makes one
  only you can read, and fails rather than reuse an existing path. Shell variables don't last
  from one command to the next, so keep the path it prints and write it out in each later
  command; `$REVIEWS` below stands for it. Files in the paper folder can be packed into the next
  submission, and a full read can hold private requested changes.
- Never edit or delete a response the researcher didn't ask you to change.

## Wait for it

```sh
valency reviews status --json --wait 20m
```

- Exit 0 with `status` `ready`: read it. Keep `target.work_version_id` and `request.id`.
- Exit 1 with a `status` such as `failed`: it won't arrive (`not_requested`, `failed`,
  `cancelled`, `unavailable`, `unknown`). Tell the researcher `message` and `next`, with
  `review_url`. Exit 1 with an `error` object instead is a refusal: follow its `next`.
- Exit 75 (`status` `incomplete`): `stop.reason` says why. Wait as `next` says, then run the
  same command. Once `target.work_version_id` is set, use it as `--version`; until then keep the
  original target (`--submission` for an upload). Add `--request` only with an id you were given
  or saw in `request.id`. After about an hour, give the researcher that command to run later.
- Without `[hub]` in this folder, name the target: `--work <id>` with `submit`'s `work_id`,
  and `--request <id>` with its `review_choice.review_request_id` when set.

## Read it

```sh
valency reviews show --json --version <id> > "$REVIEWS/review.json"
valency reviews show --json --version <id> --needs-response
valency reviews show --json --version <id> --kind weakness --min-severity major
```

`items` holds each review: its `id`, summary, opinion (`author`) and `findings`. Each finding
has its `id` (unique within its review), `kind`, `severity`, `text`, `evidence`,
`suggested_edits`, `answerable`, its `responses` (each with `id` and, when the researcher may
edit it, `revision`) and `response_state`: `needs_response`, `unanswered`, or the latest stance.
Filters only choose what is shown. Repeat `--review` and `--finding` for each id; only `--kind`,
`--severity` and `--response-state` also take comma lists.

For the researcher, summarize: the opinion, then the findings that need a response, critical
first. `valency reviews show --version <id> --full` prints them for a person.

## Respond

One response, once the researcher approved its stance and text:

```sh
valency reviews respond --json --version <id> --review <review_id> --finding <finding_id> --response-id <uuid> --status will_address --body-file "$REVIEWS/reply.md"
```

- Stances: `addressed` (the paper changed), `will_address` (a later version will), `clarified`
  (an explanation, no change), `disputed` (the researcher disagrees).
- Make the UUID once per intended reply, and keep it. A reply starting with `-` goes in a file,
  or joined to `--body` with `=`. `status` `posted` is new; `replayed` means Hub already had it.

Several approved responses in one run, from a file such as:

```json
{"version": 1, "responses": [{"response_id": "0d5c6f0e-2b51-4c38-9d4e-6a1f3b7c8e90",
  "review_id": "<review_id>", "finding_id": "weakness-1", "status": "will_address",
  "body": "We will state the variance assumption next to the bound."}]}
```

```sh
valency reviews respond --json --version <id> --batch "$REVIEWS/replies.json"
```

Each result's `status` is `posted`, `replayed`, `failed`, `uncertain` or `not_attempted`. The
batch's `next`, `retry` and `who` follow the entry it stopped at: on `failed`, do what that
says; on `uncertain`, a rate limit, or exit 75, run the same command with the same file.

## Edit or delete

Take the `revision` from the response in `valency reviews show --json`, or the last receipt:

```sh
valency reviews edit --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --status addressed --body-file "$REVIEWS/reply.md"
valency reviews delete --json --version <id> --review <review_id> --response <response_id> --if-revision <revision> --yes
```

Delete only on the researcher's yes; with `--json` nothing is asked, so `--yes` is required.
`review_response_changed` means it changed since you read it: read again, ask the researcher.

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
- **`review_write_uncertain`** (exit 75): Hub's answer was lost. For a post with
  `response_id_generated: false`, run the same command again. With `true` (`retry: false`), run
  it again with `--response-id` set to the error's `response_id`, and the same target, review,
  finding, stance and reply. For an edit, delete or done mark, read the target back with
  `valency reviews show --json` before running anything again.
- **`review_input_required`**, **`review_exact_target_required`** (exit 2): add what the message
  names.
