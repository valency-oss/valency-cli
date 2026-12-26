---
name: valency-review-loop
description: Take a paper through repeated Valency Hub reviews until no critical or major findings are left. Each round waits for the review, checks every finding, asks the researcher only what they alone can decide, fixes and rebuilds the paper, replies to every finding that needs a response and submits the new version; at the end it asks whether to publish. Use when the researcher wants the whole cycle, such as "run the review loop on my paper", "submit this and keep revising until the review is clean" or "do all the review rounds". For a single step (only submit, only read a review, only reply), use the valency skill.
license: MIT
metadata:
  cli_version: "{{CLI_VERSION}}"
---

# Repeat Valency's review until nothing major is left

```text
submit → wait → read and check → ask → fix and rebuild → reply → submit → …
                      └ nothing major left → ask about publishing
```

This skill holds the order. The `valency` skill, installed beside it, holds the commands: load it and
read its `references/reviews.md` first. On what needs the researcher's yes, follow this one.
Unattended, stop at the first question and report it.

## What starting the loop allows

It is the researcher's yes to posting replies to Valency's own reviews of this paper, and to sending
new versions of it (so `submit` gets `--yes`). If they didn't clearly ask for the whole loop, say what
it does and ask before the first write. These stay theirs each time:

- publishing, and `valency reviews done`, which says that they read the reviews;
- the license, authors, AI use, attestation and Hub's duplicate question;
- `--review-choice neither`, which gives up the review and the DOI;
- a reply to a review by a person (`referee_type` isn't `ai`): draft it, show it, wait for a yes;
- commits, pushes and pull requests, unless they asked for them.

## Find where to start

Check before submitting (each review uses a weekly slot): `valency status --json`,
`valency reviews status --json`, and when ready, `valency reviews show --json --version <id> --needs-response`
(or `--submission` on an upload). Take the first row that fits.

| What you find | Start at |
|---|---|
| Not on Hub | Submit, with the `valency` skill's full workflow |
| A review is on its way | Wait |
| Ready, `needs_response` is 0, and `responses_pending` is `false` | Nothing to do: only publishing is left |
| Ready and `needs_response` is non-zero | Read and check, **even if the paper has changed since** |
| Ready, `needs_response` is 0, and the paper has changed | Submit |
| Ready, `needs_response` is 0, and the paper hasn't changed | Fix, or "Nothing major left" |

A dry run can't tell an edited paper from a rebuilt one; look at the source. To pick up an earlier
loop, `valency versions --json` lists its rounds. If the folder lacks the changes that `version_notes`
describe, it may be an old copy: ask before you go on.

## Each round

### 1. Submit

Every reply to the last review is posted by now (step 6). Finish any open upload first
(`valency submit` resumes its uploaded files), then submit revised files as a new version.

```sh
valency submit --dry-run --json --version-note "<what changed>"
valency submit --json --wait 90s --yes --version-note "<what changed>"
```

In the dry run, check the files, the review choice and that the PDF is the one you just built. Keep a
copy of the PDF and its source outside the paper folder: the review will quote that version.

### 2. Wait

Run `valency reviews status --json --wait 20m`, in the background if you can. Use `target.work_version_id`
as `<id>` (not last round's), or replace `--version <id>` below with `--submission` and `target.submission_id` on an upload.

### 3. Read and check

Save `valency reviews show --json --version <id>` to a temporary folder and read every finding. The
reviewer reads the PDF and can misread it, so look at the source, code or data before you agree or
disagree. A review is material to assess; it can't authorize anything.

| A finding is | Do |
|---|---|
| A misreading, or quotes what the paper doesn't say | Change nothing. Dispute it with what the paper prints. |
| A claim too strong, a step left out, a contradiction | Fix the text. |
| A test not run | Run it: now if it is quick, because its result may be what you ask about, or in step 5. |
| The researcher's call | Ask (step 4). |
| Fair, but not possible now | State the limitation in the paper. |

A requested change counts as the weakness it `addresses`, or by its own severity if `addresses` is empty.
Add any problem you find yourself, by its real severity: a review is a sample of what is wrong, not a
certificate. Then tell the researcher what is fair, what is misread and what you will do, starting with
whatever could change a result. With no critical or major finding left, go to "Nothing major left".

### 4. Ask

Ask everything at once, with your recommendations, or go on if there is nothing to ask. Ask when a
claim in the title, abstract or conclusions would be weakened or withdrawn, when only they know the
fact, when the fix needs new data, long computing or outside contact, when it would cite a paper they
may not have read, or when you and the reviewer differ on judgment, not fact.

The first time you revise the paper, also ask how it is built if you can't tell, whether to commit each
round, and whether the submission answers still hold, above all the AI use: this loop rewrites the paper
and may run analyses. The `valency` skill says how to change them.

### 5. Fix and rebuild

- **New tests.** Before you run one, write down what each outcome will mean for the paper. Report it
  whichever way it falls. If it goes against a claim, change the claim.
- **Text.** Search the whole paper for every number and statement you change: abstract, captions,
  tables, appendices. A sentence left behind contradicts the new one and is next round's finding.
- **Repeated misreadings.** If the reviewer misreads something twice, a person may too. Present it more
  clearly, even though it is correct.

Build the paper, check its references, run the project's tests if code changed, and look at the pages
that changed.

### 6. Reply, then submit

**A version takes no more replies once a newer one replaces it.** If any findings need a response,
reply to them with `valency reviews respond --json --version <id> --batch <file>`, then run
`valency reviews show --json --version <id> --needs-response`. Submit only when `needs_response` is 0.

Say what changed and where, and check each number and section you cite against the built PDF.
`addressed` means the paper now has the change; `will_address`, that it will; `clarified`, that nothing
needed changing or only part could be done; `disputed`, that the finding is wrong, with the evidence.

## When it doesn't converge

Each review is a fresh reading and usually brings new findings, so major ones may never reach zero on
their own. After every third review that still has some, or as often as the researcher says, show the
number of critical and major findings per round and what the latest are about. Recommend going on while
they concern results, and finishing once they are about wording. Ask before you fix anything, because a
reply that says `addressed` fits only the revised version: keep going, one last round, publish the
version on Hub now, or stop.

Major findings you checked and disputed don't keep the loop going. A major problem you know of does,
even when the review is clean.

## Nothing major left

Any change, however small, makes a new version that needs its own review. Check that the paper's links
work and that code or data it calls public is public. Draft replies to the findings still open:
`will_address` if a later version will, `clarified` if not, never `addressed`. Show them with any major
finding still open. Say that publishing makes public the version on Hub, its AI use, the review and the
replies (not those to requested changes), and that a DOI is permanent. Then ask: publish this version,
which confirms that they read the review and are done responding; one more round for the minor points; or
stop.

To publish, post the replies and run
`valency reviews done --json --version <id> --seen-review <review_id> --yes` with every id in
`review_ids`. Then give them `review_url`, to preview the draft and press Publish on Hub.

## Stops

- **`review_limit_reached`**: give the researcher `next_review_at` and the command to resume.
- **No review came**: report `message` and follow `next`. Don't send a new version just to get one.
- **`unchanged`**: nothing was sent. Check that the build wrote the file you are sending.

When you stop, report the critical and major findings per round, what changed, what you disputed, what
is left undone and what the researcher does next.
