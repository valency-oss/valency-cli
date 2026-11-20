---
name: valency
description: Prepare and submit the paper in this folder to Valency Hub with the valency CLI. Use when the user asks to submit, send or upload a paper to Valency or Hub, to send a new version of a paper already on Hub, or to prepare its submission details (license, authors, AI use).
license: MIT
metadata:
  cli_version: "{{CLI_VERSION}}"
---

# Submit a paper to Valency Hub

You help a researcher submit the paper in this folder to Valency Hub. The `valency` CLI does the
work. You ask the researcher its questions in conversation and pass their answers to it. The CLI
takes the paper as far as an unpublished draft on Hub. The researcher previews and publishes the
draft on Hub. Nothing you run publishes it.

## Rules

- **Never handle the token.** The researcher sets `VALENCY_TOKEN` in their own shell. Never ask
  for it, read it, print it, pass it on a command line or write it to a file. Don't run commands
  that print the environment (`env`, `printenv`, `set`, `echo $VALENCY_TOKEN`), and don't read
  shell profiles. If a command reports `cli_token_missing` or `cli_token_invalid`, tell the
  researcher the fix from [references/errors.md](references/errors.md) and wait for them.
- **Ask before anything writes.** `valency init` and `valency submit` write `valency.toml` or
  send the paper to Hub. Run them only after the researcher has told you, in this conversation,
  the license, the authors and how AI was used, and has confirmed the attestation. When
  `valency.toml` already exists, the researcher's confirmation that its answers still hold is
  enough. Never choose an answer for them. Run `valency skill install` only when the researcher
  agrees to add the skill's folders. `valency reference`, `valency authors draft` and
  `valency check` write nothing, so you can run them first. `valency authors draft` sends the
  start of each `.tex` file to Hub to read the author list.
- **Submit only when asked to.** If the researcher asked you only to prepare the submission, stop
  after `valency check` and tell them the paper is ready to submit.
- **Only `valency init` writes `valency.toml`.** Don't edit it yourself. To change an answer, run
  `valency init` again with new answers. Never delete its `[hub]` table: that table links the
  folder to the paper on Hub.
- **Read the JSON, not the messages.** With `--json`, stdout gets exactly one JSON object. Messages
  for people go to stderr. One exception: a mistyped flag exits 2 with nothing on stdout, and the
  reason is on stderr.
- **Run commands without a terminal attached,** as agent shells normally do. Given a terminal,
  `submit` asks its questions there and waits for an answer.
- **Leave `VALENCY_HUB_URL` alone** unless the researcher asks you to use another Hub, such as
  staging.

## Commands

This is the only list of commands and flags in this skill.

| Command | Writes | What it does |
|---|---|---|
| `valency reference --json` | nothing | The licenses, fields, topics, credit roles and AI templates Hub accepts. |
| `valency authors draft --json` | nothing | Drafts the author list from the paper's `.tex` files, the researcher's Hub account and their author book. |
| `valency init --answers <file> --json` | `valency.toml`, the author book | Checks the answers with Hub, writes `valency.toml`, and adds the authors to the researcher's author book. `--answers -` reads stdin. |
| `valency init --answers <file> --yes --json` | `valency.toml`, the author book | The same, and replaces an existing `valency.toml`. Its `[hub]` table is kept. |
| `valency check --json` | nothing | Lists the files `submit` sends and checks `valency.toml` with Hub. |
| `valency submit --json --wait 90s` | Hub, `valency.toml`'s `[hub]` | Uploads the folder, waits up to 90 s for Hub to read it, saves the answers and makes the draft. |
| `valency submit --yes --json --wait 90s` | Hub, `valency.toml`'s `[hub]` | The same, and answers yes to the question `submit` stopped on. |
| `valency skill install` | `.agents/skills/`, `.claude/skills/` | Installs this skill in this folder. |
| `valency skill install --global` | `~/.agents/skills/`, `~/.claude/skills/` | Installs this skill for all of the researcher's projects. |

`submit` sometimes needs a yes from the researcher: to send a new version of a paper already on
Hub, to finish a submission waiting in review on Hub (this replaces edits made there), or to send
the folder as a new paper when the old one was removed from Hub. Without `--yes`, it stops with
exit 2 and `confirmation_needed`, and the question is in `error.message`. Ask the researcher that
question. Run the `--yes` form only when they say yes.

Every command exits with one of these codes:

| Exit | Meaning | What you do |
|---|---|---|
| 0 | Done. | Continue. |
| 1 | Failed. `error.code` says why. | Look up the code in [references/errors.md](references/errors.md). |
| 2 | Bad flags, `init` without `--answers`, or `submit` needs a yes (`confirmation_needed`). The CLI never prompts without a terminal. | Fix the command, or ask the researcher the question in `error.message`. |
| 75 | Not finished, and not failed. | Run the same command again. See "Exit 75" below. |
| 141 | The program reading the output closed it early, as `head` does. The command stopped there and may not have finished. | Run it again without the pipe before you rely on the result. Never pipe `init` or `submit`. |

## Workflow

1. **Look at the folder.** Find the paper: a main `.tex` file or a PDF. If `valency.toml` exists,
   read it. It holds earlier answers. Its `[hub]` table says where the paper stands on Hub:
   - A `submission` id (with or without `work`): an earlier `submit` didn't finish, and the next
     `submit` continues it. Ask the researcher whether the answers still hold. If they do, go to
     step 6 without rewriting them.
   - A `work` id and no `submission`: the paper is on Hub, and `submit` sends a new version. Ask
     whether the answers still hold, and what changed in this version. Write the earlier answers
     with the new `version_notes` as in step 5, using the `--yes` form, then go to step 6.
   - No `[hub]` table: if the answers still hold, go to step 6.
2. **Load the choices.** Run `valency reference --json`. Use it to look up ids and to suggest a few
   likely options. Don't paste whole lists to the researcher.
3. **Draft the authors.** Run `valency authors draft --json`. Show the researcher the authors in
   byline order. Ask them to confirm each name, the order and the affiliations, and to give an
   email for each co-author who has none. An ORCID iD is optional. One person is marked `me`: the
   researcher. If the researcher isn't an author and submits for an organization on the byline,
   remove their entry, and confirm the organization is on the byline instead.
4. **Ask the questions.** Ask one topic at a time, in this order:
   1. The license readers see on the paper.
   2. Whether the paper was published elsewhere, or has a preprint: its DOI or URL.
   3. The primary field, any secondary fields, up to ten topics, and keywords.
   4. How AI contributed: which tools, and in which credit roles. "None" is a valid answer. If you
      helped with this paper earlier, say so, and let the researcher decide how to record it.
      Each tool is one of the templates in `reference`. When the researcher names a tool without
      its model, such as "Claude", ask which model it was. Use the template named "Other" only
      when they don't know.
   5. Code, data or formal proofs that go with the paper: their links.
   6. For a new version only (a `work` id in `[hub]`): notes on what changed.
   7. The attestation, word for word: "I am an author of this work or am authorized to submit it
      on behalf of an organization on its byline." Set `attested` only when the researcher says
      yes.

   Hub reads the title and abstract from the paper. Set them only when the researcher asks to
   change them.
5. **Write the answers.** Write them as JSON, in the format in
   [references/answers.md](references/answers.md), to a file outside the paper folder, such as a
   temporary directory. A file inside the folder would be sent with the paper. Then run
   `valency init --answers <file> --json`. Use the `--yes` form only when `valency.toml` already
   exists and the researcher has agreed to replace its answers. If it exits 1 with
   `answers_invalid`, the message names a line and column in the file, or each
   `error.errors[].path` names a field. Ask the researcher about each one, fix the file and run the
   same command again. Once `init` exits 0, delete the answers file: it holds every co-author's
   email.
6. **Check.** Run `valency check --json`. Show the researcher which files will be sent and which
   are left out. A file they want left out goes in `.hubignore`, which takes `.gitignore` patterns.
   Fix each `error.errors[].path` with the researcher, as in step 5. If the researcher asked only to
   prepare the submission, stop here.
7. **Submit.** Run `valency submit --json --wait 90s`. On exit 2 with `error.code`
   `confirmation_needed`, ask the researcher the question in `error.message`, word for word. If
   they say yes, run `valency submit --yes --json --wait 90s`. Otherwise read `status`:
   - `finalized`: go to step 8. If `finalized_by` is `wizard`, the submission was finished in
     Hub's web form before these answers were saved: none of them reached Hub. If it is
     `wizard_after_save`, the answers were saved but the AI use and the code, data or proofs
     answers weren't sent. In either case, tell the researcher to check those answers on Hub
     before publishing.
   - `unchanged`: the paper's files match the version already on Hub (named by `title`), so
     nothing was sent. Answers changed in `valency.toml` since then were not sent either; tell the
     researcher.
   - `incomplete` (exit 75): `reason` is `interrupted`, `wait_expired` or `rate_limited`. See
     "Exit 75" below.
   - `failed`: Hub couldn't read the paper. See "A submission that failed" in
     [references/errors.md](references/errors.md).
   - no `status`, an `error` object (exit 1): look up `error.code` in
     [references/errors.md](references/errors.md).
8. **Hand over.** Give the researcher `review_url`. Tell them to open it, choose **Preview how it
   reads**, and then **Publish this version** when it looks right. For a PDF, the full preview can
   take a few more minutes to appear at the same link.

## Exit 75

Exit 75 means the command stopped before it finished, and running it again continues from where it
stopped. It is not a failure. It happens when Hub is still reading the paper at the end of
`--wait`, and when Hub asks the CLI to slow down.

- Run the same command again, with the same flags, input and folder. A `next` field says the same
  thing for a person; don't run the bare command it names.
- If `reason` or `error.code` is `rate_limited`, wait a minute or two first.
- A run that continues never sends the paper twice.
- If it still exits 75 after about 10 minutes, stop. Tell the researcher which command to run again
  later. If the JSON has a `review_url`, give them that too.
