---
name: valency
description: Valency Hub submission and review workflow with the valency CLI. Use to prepare paper details (license, authors, AI use), submit a new paper or version, wait for, read, and respond to a Valency review, or upload OCRS reviews to a Hub collection.
license: MIT
metadata:
  cli_version: "{{CLI_VERSION}}"
---

# Submit a paper to Valency Hub

Gather the researcher's answers, then use `valency` to check and upload an unpublished draft.
The researcher previews and publishes it on Hub. For Valency's review (wait, read, respond, mark
done), read `references/reviews.md`. To revise and resubmit until a review finds nothing major, use the
`valency-review-loop` skill. To upload reviews to a collection, read `references/uploads.md` instead.

Read `valency <command> --help` before first use. `valency init --help` includes example answers.
Use a non-interactive shell and `--json`. Follow `next` on failure. When `who` is `researcher`,
give them `next` and any `review_url`, then wait. Unattended, report the blocker and stop.

## Two paths

- **Researcher present**, the default: you ask the researcher for each of their calls below, in
  conversation, and they answer.
- **Unattended**: the researcher set you up to submit without them, in a CI job or with an
  instruction such as "submit this on your own". You are on this path only when the researcher
  said so, or set the run up that way. Being run without a terminal is not enough, and neither is
  a missing researcher: when in doubt, take the first path and ask.

On the unattended path:

- **You fill the answers.** Reuse `valency.toml` when it exists. Otherwise take each answer from
  the paper, the repository, `valency init --questions --json` (its `draft` holds the author
  draft, or the saved author list when `valency.toml` has one, and the author book) and any defaults the researcher gave when they set the run up.
- **The attestation is the researcher's.** Setting up an unattended submission is their
  confirmation that they are an author or are authorized to submit it. Set `attested` to `true` on
  that basis: it records what they gave, not a statement you make yourself.
- **Co-author emails** come from the paper, the author book (`draft.book`) or an earlier
  `valency.toml`; `submit` sends only what `valency.toml` holds. Never invent one. When one is
  missing, Hub refuses the answers with `who` set to `researcher`: report that and stop.
- **Hub's duplicate question**: answer it only when you know (an update of the matched paper is
  `new-version`); otherwise report it, as the researcher's call, and stop.
- Use `--yes` for `init --answers` and actual uploads only. Never invent a `review_choice`.
- **Honor both `who` and `retry`.** When `who` is `researcher`, report `next` and any
  `review_url` and stop. If `retry` is `true`, follow `next` and the ten-minute limit below.
  If `retry` is `false`, correct what `next` describes or report the blocker; never repeat unchanged.
- **The run ends at the draft.** Report that it awaits the researcher's approval, with `review_url`.

## The token

The CLI reads `VALENCY_TOKEN` from the researcher's shell. Never ask for, read, print or record
it; never print the environment. For token problems, give the researcher the error's `next`.

## The researcher's call

These are **the researcher's call**. With the researcher present, propose options from `reference`
and `draft`, ask, and record exactly what they answer. On the unattended path, fill them as above:

- **Which file is the paper** when `paper.needs_choice` is true. Use the researcher's choice or
  ask (unattended without one, stop). Rerun step 2 with `--pdf` or `--tex`. Copy `paper.chosen`'s
  `pdf` or `tex` into the answers even if the folder remains ambiguous. Prefer a PDF when possible.
- **The license**, any earlier publication (a DOI or URL), and the review and DOI (`review_choice`).
- **The fields, topics and keywords.**
- **The authors.** Show the draft in byline order and have them confirm each name, the order and
  the affiliations. Ask for each co-author's email. The draft lists the researcher first when it
  can't place them; if they sign for an organization on the byline and aren't an author, remove
  that entry and add the organization, whose id comes from them.
- **AI use**: each tool, and its credit roles. "None" is a valid answer. A tool named without its
  model, such as "Claude", gets a follow-up question for the model; use the "Other" template only
  when they don't know. If you helped with this paper, say so; they decide how to record it.
- **Code, data or proofs** that go with the paper, and **version notes**, for a new version only.
- **The attestation.** Ask it word for word, as `valency init --help` gives it, and set `attested`
  only on their yes.
- **Any yes** a command asks for (replacing earlier answers, `submit`'s question, installing the
  skill), and the answer to Hub's duplicate question.

Hub reads the title and abstract from the paper. Set them only when the researcher asks to.

## Files

- Pipe answers to `valency init --answers - --json` (add `--yes` unattended). If using a file,
  keep it outside the paper folder and delete it after success. It contains author emails.
- **`valency.toml`** holds the answers. `init` writes the complete answers; `authors import`
  and `authors draft` write only its author list, preserving other fields and comments. To
  change other answers, rerun `init`, adding `--yes` when authorized to replace them. It holds
  author emails: the CLI adds it to `.gitignore`, and only the researcher decides to commit it.
- **The `[hub]` table** in `valency.toml` links the folder to its submission and paper on Hub.
  `submit` keeps it up to date; leave it in place.

## Workflow

For byline-only preparation, use `valency authors import` (local JSON) or `valency authors draft`
(Hub extraction); `valency authors show` reads it offline. Read each command's help first.
Complete an authors-only draft through `init` before submission.

1. **Read the folder.** Find the paper: a main `.tex` file or a PDF. If `valency.toml` exists,
   its `[hub]` table sets the branch:
   - **A `submission` id**: an earlier `submit` stopped, and the next one resumes it with the
     files it already uploaded. Ask whether the answers still hold, and whether the paper's files
     changed since; changed files go to Hub only as a later version. If they hold, go to step 5.
   - **A `work` id alone**: the paper is on Hub, and `submit` sends a new version. Ask whether the
     earlier answers still hold and what changed. If they changed, write them again (step 4,
     `--yes`). Go to step 5, with `--version-note "<what changed>"` in steps 5, 6 and every retry.
   - **No `[hub]` table**: if the researcher confirms the earlier answers, go to step 5.
2. **Gather the choices.** Run `valency init --questions --json`. It prints `reference` (Hub's
   lists), `draft` (the author draft), `paper` (candidate files), and `review_choice` (`options` and `suggested`).
3. **Ask** for each of the researcher's calls above, one topic at a time, in that order. On the
   unattended path, fill them instead.
4. **Write the answers** in the format `valency init --help` gives, then run
   `valency init --answers <file> --json`. On the unattended path, run
   `valency init --answers <file> --yes --json`.
5. **Dry run.** Run `valency submit --dry-run --json` without `--yes` or `--wait`, even unattended.
   Include step 6's `--work <id>` if any. Show
   the researcher the files in the archive and those left out, and tell them `paper.message`,
   `plan.message` and `review_choice.message`: how Hub reads it and what `submit` would do. Files
   they want left out go in `.hubignore`, but never all of them (`archive_empty`). If they asked
   only to prepare the paper, stop here. Unattended, check the list yourself: build output, notes and unneeded data go there.
6. **Submit.** Run `valency submit --json --wait 90s`, or `valency submit --json --wait 90s --yes`
   on the unattended path. When the researcher named the paper this is a new version of, add
   `--work <id>` with that paper's work id, here, in step 5 and on every retry, whatever `[hub]`
   holds: the CLI then stops on `work_mismatch` or `work_removed`, not sending the folder elsewhere.
7. **Hand over**, as below. `valency status --json` says where the paper stands at any time.

For several papers in one repository, pass the paper's folder as DIR: `valency submit works/x`.

## Stop points

- **`confirmation_needed`** (exit 2): `submit` has a question only the researcher can answer.
  Ask them the question in `error.message`, word for word. On a yes, run the same command with
  `--yes`. On a no, stop, and tell them that step wasn't taken. For Hub's duplicate question
  (`reason` `integrity_response_required`), ask which of `allowed_answers` fits `match` (see
  `submit --help`) and rerun with `answer_with`'s flags (plus `--yes`, which never answers it).
- **`review_limit_reached`** (exit 1): Hub's weekly review allowance is spent; the upload stays open.
  Ask the researcher, with `next_review_at`: wait and rerun after it, or rerun now with
  `--review-choice neither` (no review, so no DOI). Never choose `neither` for them.
- **Exit 75**: follow `next`. If `retry` is false, never repeat unchanged (see `references/reviews.md`
  for uncertain writes). Otherwise rerun after the wait `next` names. Each submission resumes
  the last. With the researcher present, leave `--yes` off `submit` (each yes answers one question;
  a rerun may ask another), and keep the `--yes` they agreed to on `init`. Unattended, keep every
  flag, `--work` included. After about ten minutes of exit 75 (a review wait: the limit in that
  file), stop and give the researcher the command to run later, with `review_url` when it is set.

## Hand over

When `submit` reports `finalized`, give the researcher `review_url` and `review_choice`. The draft
is unpublished. Preview it on Hub. If reviews arrive, read them and respond as authorized. Before
publishing, the researcher must acknowledge completion (see `references/reviews.md`). Unattended,
hand back the draft for approval. Never mark responses done without authorization.

- **`finalized_by` is `wizard`**: the submission was finished in Hub's web form before these
  answers were saved. Ask the researcher to check every answer on Hub before they publish.
- **`finalized_by` is `wizard_after_save`**: the answers were saved, but the web form finished the
  submission first. Ask the researcher to check the AI use and the code, data or proofs on Hub
  before they publish.
- **`unchanged`**: nothing was sent, answers included: the files match the version on Hub. Name
  the paper by its `title`; with `linked`, say the folder is now linked to it.
