---
name: valency
description: Valency Hub submission of the paper in this folder with the valency CLI. Use to submit a new paper, send a new version of one already on Hub, or only prepare its details (license, authors, AI use).
license: MIT
metadata:
  cli_version: "{{CLI_VERSION}}"
---

# Submit a paper to Valency Hub

Gather the researcher's answers, then use `valency` to check and upload an unpublished draft.
The researcher previews and publishes it on Hub.

`valency --help` and `valency <command> --help` state every command and flag, what each one
writes and sends, the exit codes, and the JSON fields. `valency init --help` gives the answers
format with a full example. Read the help for a command before you first run it.

Run every command from a plain, non-interactive shell, so a question comes back as JSON rather
than a prompt that waits. With `--json`, a failure carries `next`, `retry` and `who`. Do what
`next` says. When `who` is `researcher`, the step is **the researcher's call**: tell them `next`,
with any `review_url` the JSON has, and wait for them. On the unattended path, report it and stop.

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
- **Pass `--yes`** to `init` and `submit` so questions don't stop the run; never invent a `review_choice`.
- **Which file is the paper** stays the researcher's: keep `pdf` or `tex` from `valency.toml`, or
  set the one they gave when they set the run up. Otherwise leave both out, and handle
  `paper_choice_needed` as a stop point.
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

- **Which file is the paper**, first, when `paper.ambiguous`: one of `paper.candidates`, or a built
  PDF such as `build/main.pdf`. A candidate with `recommended: true` is the PDF built from the
  LaTeX main file: propose it first, and say why: Hub reads PDFs more reliably than LaTeX source.
  The researcher may still choose the LaTeX. Then rerun step 2 with `--pdf` or `--tex` for its
  author draft (the recommended PDF's is drafted from its LaTeX source), and write it as `pdf` or
  `tex` in the answers.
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

- **The answers file** goes in a temporary directory outside the paper folder, as everything in the
  folder is uploaded with the paper. Delete it once `valency init` exits 0: it holds every email.
- **`valency.toml`** holds the answers. `init` writes the complete answers; `authors import`
  and `authors draft` write only its author list, preserving other fields and comments. To
  change other answers, rerun `init`, adding `--yes` when authorized to replace them.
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
2. **Gather the choices.** Run `valency init --questions --json`. It prints `reference`, the lists
   Hub accepts, `draft`, the author draft, and `paper`, the files that could be the paper.
3. **Ask** for each of the researcher's calls above, one topic at a time, in that order. On the
   unattended path, fill them instead.
4. **Write the answers** in the format `valency init --help` gives, then run
   `valency init --answers <file> --json`. On the unattended path, run
   `valency init --answers <file> --yes --json`.
5. **Dry run.** Run `valency submit --dry-run --json`, with step 6's `--work <id>` if any. Show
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
- **`paper_choice_needed`** (exit 2): the folder holds a LaTeX main file and the PDF built from
  it, and `valency.toml` doesn't say which is the paper. It is the researcher's call. Ask them,
  recommending the PDF (`error.candidates`, `recommended`), then rerun `init` with their answer as
  `pdf` or `tex`. On the unattended path, report it and stop.
- **`pdf_stale`** (exit 2): the PDF is older than a `.tex` file in the folder, so it may not match
  the source. Ask the researcher to rebuild it, or to choose for this run: `--pdf <file>` sends it
  as it is, `--tex <file>` sends the LaTeX. On the unattended path, report it and stop.
- **`review_limit_reached`** (exit 1): Hub's weekly review allowance is spent; the upload stays open.
  Ask the researcher, with `next_review_at`: wait and rerun after it, or rerun now with
  `--review-choice neither` (no review, so no DOI). Never choose `neither` for them.
- **Exit 75**: the command stopped before it finished. Run the same command again, after the wait
  `next` names; each run picks up where the last one stopped. With the researcher present, leave
  `--yes` off `submit` (each yes answers one question, and the next run may ask a new one), and
  keep the `--yes` they agreed to on `init`. Unattended, keep every flag, `--work` included. After
  about ten minutes of exit 75, stop and give the researcher the command to run later, with
  `review_url` when the JSON has one.

## Hand over

When `submit` reports `finalized`, give the researcher `review_url` and what Hub saved in
`review_choice`: they open the link, choose **Preview how it reads**, then **Publish this
version**. A PDF preview can take a few more minutes.
Unattended, report that the draft is waiting for their approval, with `review_url`.

- **`finalized_by` is `wizard`**: the submission was finished in Hub's web form before these
  answers were saved. Ask the researcher to check every answer on Hub before they publish.
- **`finalized_by` is `wizard_after_save`**: the answers were saved, but the web form finished the
  submission first. Ask the researcher to check the AI use and the code, data or proofs on Hub
  before they publish.
- **`unchanged`**: nothing was sent, answers included: the files match the version on Hub. Name
  the paper by its `title`; with `linked`, say the folder is now linked to it.
