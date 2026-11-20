---
name: valency
description: Valency Hub submission of the paper in this folder with the valency CLI. Use to submit a new paper, send a new version of one already on Hub, or only prepare its details (license, authors, AI use).
license: MIT
metadata:
  cli_version: "{{CLI_VERSION}}"
---

# Submit a paper to Valency Hub

The `valency` CLI does the work: it checks the answers, uploads the folder and makes an
unpublished draft on Hub. Your part is to gather the researcher's answers in conversation and run
the commands in order. The researcher previews and publishes the draft on Hub.

`valency --help` and `valency <command> --help` state every command and flag, what each one
writes and sends, the exit codes, and the JSON fields. `valency init --help` gives the answers
format with a full example. Read the help for a command before you first run it.

With `--json`, a failure carries `next`, `retry` and `who`. Do what `next` says. When `who` is
`researcher`, the step is **the researcher's call**: tell them `next`, and wait for them.

## The token

The researcher keeps `VALENCY_TOKEN` in their own shell, and the CLI reads it from there. Leave it
entirely to them: never ask for it, read it, print it or write it down, and run nothing that
prints the environment. When a command reports a token problem, give the researcher the error's
`next`.

## The researcher's call

These are **the researcher's call**. Propose options from `reference` and the author draft, ask,
and record exactly what they answer:

- **The license**, and whether the paper was published elsewhere (a DOI or URL).
- **The fields, topics and keywords.**
- **The authors.** Show the draft in byline order and have them confirm each name, the order and
  the affiliations. Ask for each co-author's email. An organization's id comes from them.
- **AI use**: each tool, and its credit roles. "None" is a valid answer. A tool named without its
  model, such as "Claude", gets a follow-up question for the model; use the template named
  "Other" only when they don't know. If you helped with this paper, say so, and let them decide
  how to record it.
- **Code, data or proofs** that go with the paper.
- **Version notes**, for a new version only.
- **The attestation.** Ask it word for word, as `valency init --help` gives it, and set `attested`
  only on their yes.
- **Any yes** a command asks for: replacing earlier answers, `submit`'s question, installing the
  skill.

Hub reads the title and abstract from the paper. Set them only when the researcher asks to.

## Files

- **The answers file** goes in a temporary directory outside the paper folder, because everything
  in the folder is uploaded with the paper. Delete it once `valency init` exits 0: it holds every
  co-author's email.
- **`valency.toml`** is written by `valency init` alone. To change an answer, run `init` again
  with the new answers, adding `--yes` once the researcher agrees to replace the old ones.
- **The `[hub]` table** in `valency.toml` links the folder to its submission and paper on Hub.
  `submit` keeps it up to date; leave it in place.

## Workflow

1. **Read the folder.** Find the paper: a main `.tex` file or a PDF. If `valency.toml` exists,
   its `[hub]` table sets the branch:
   - **A `submission` id**: an earlier `submit` stopped, and the next one resumes it. Ask whether
     the answers still hold; if they do, go to step 5.
   - **A `work` id alone**: the paper is on Hub, and `submit` sends a new version. Ask what
     changed, write the answers again with the new `version_notes` (step 4, with `--yes`), then
     go to step 5.
   - **No `[hub]` table**: if the researcher confirms the earlier answers, go to step 5.
2. **Gather the choices.** Run `valency reference --json`, then `valency authors draft --json`.
3. **Ask** for each of the researcher's calls above, one topic at a time, in that order.
4. **Write the answers** in the format `valency init --help` gives, then run
   `valency init --answers <file> --json`.
5. **Check.** Run `valency check --json`, and show the researcher which files will be sent and
   which are left out. A file they want left out goes in `.hubignore`. If they asked only to
   prepare the paper, stop here: tell them it's ready to submit.
6. **Submit.** Run `valency submit --json --wait 90s`.
7. **Hand over**, as below.

## Stop points

- **`confirmation_needed`** (exit 2): `submit` has a question only the researcher can answer.
  Ask them the question in `error.message`, word for word. On a yes, run the same command with
  `--yes`. On a no, stop: this run changed nothing on Hub, and a submission the question names
  stays there as it is.
- **Exit 75**: the command stopped before it finished. Run the same command again, after the wait
  `next` names. Each run picks up where the last one stopped. After about ten minutes of exit 75,
  stop and tell the researcher which command to run later.

## Hand over

Nothing you run publishes the paper. When `submit` reports `finalized`, give the researcher
`review_url`: they open it, choose **Preview how it reads**, then **Publish this version**. A PDF's
full preview can take a few more minutes to appear.

- **`finalized_by` is `wizard`** or **`wizard_after_save`**: the submission was finished in Hub's
  web form, so some answers didn't reach Hub. Ask the researcher to check the answers on Hub
  before they publish.
- **`unchanged`**: the paper's files match the version already on Hub, so nothing was sent,
  including any answers changed since. Tell the researcher, naming the paper by its `title`.
