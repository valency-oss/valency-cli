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
  `valency check` only read, so you can run them first.
- **Only `valency init` writes `valency.toml`.** Don't edit it yourself. To change an answer, run
  `valency init` again with new answers. Never delete its `[hub]` table: that table links the
  folder to the paper on Hub.
- **Read the JSON, not the messages.** With `--json`, stdout gets exactly one JSON object. Messages
  for people go to stderr.
- **Leave `VALENCY_HUB_URL` alone** unless the researcher asks you to use another Hub, such as
  staging.

## Commands

This is the only list of commands and flags in this skill.

| Command | Writes | What it does |
|---|---|---|
| `valency reference --json` | nothing | The licenses, fields, topics, credit roles and AI templates Hub accepts. |
| `valency authors draft --json` | nothing | Drafts the author list from the paper's `.tex` files, the researcher's Hub account and their author book. |
| `valency init --answers <file> --json` | `valency.toml` | Checks the answers with Hub, then writes `valency.toml`. `--answers -` reads stdin. |
| `valency init --answers <file> --yes --json` | `valency.toml` | The same, and replaces an existing `valency.toml`. Its `[hub]` table is kept. |
| `valency check --json` | nothing | Lists the files `submit` sends and checks `valency.toml` with Hub. |
| `valency submit --yes --json --wait 90s` | Hub, `valency.toml`'s `[hub]` | Uploads the folder, waits up to 90 s for Hub to read it, saves the answers and makes the draft. |
| `valency skill install` | `.agents/skills/`, `.claude/skills/` | Installs this skill in this folder. `--global` installs it for all of the researcher's projects. |

`--yes` answers yes to every confirmation. For `submit`, that means: send a new version of a paper
already on Hub, or finish a submission that is waiting in review on Hub, which replaces edits made
there. Ask the researcher before you pass `--yes` in those cases.

Every command exits with one of four codes:

| Exit | Meaning | What you do |
|---|---|---|
| 0 | Done. | Continue. |
| 1 | Failed. `error.code` says why. | Look up the code in [references/errors.md](references/errors.md). |
| 2 | Bad flags, or `init` without `--answers`. The CLI never prompts without a terminal. | Fix the command. |
| 75 | Not finished, and not failed. | Run the same command again. See "Exit 75" below. |

## Workflow

1. **Look at the folder.** Find the paper: a main `.tex` file or a PDF. If `valency.toml` exists,
   read it. It holds earlier answers. A `[hub]` table in it means the paper is already on Hub, and
   `submit` sends a new version. Ask the researcher whether the earlier answers still hold. If they
   do, go to step 6.
2. **Load the choices.** Run `valency reference --json`. Use it to look up ids and to suggest a few
   likely options. Don't paste whole lists to the researcher.
3. **Draft the authors.** Run `valency authors draft --json`. Show the researcher the authors in
   byline order. Ask them to confirm each name, the order and the affiliations, and to give an
   email for each co-author who has none. An ORCID iD is optional. Exactly one person is marked
   `me`: the researcher.
4. **Ask the questions.** Ask one topic at a time, in this order:
   1. The license readers see on the paper.
   2. Whether the paper was published elsewhere, or has a preprint: its DOI or URL.
   3. The primary field, any secondary fields, up to five topics, and keywords.
   4. How AI contributed: which tools, and in which credit roles. "None" is a valid answer. If you
      helped with this paper earlier, say so, and let the researcher decide how to record it.
      Each tool is one of the templates in `reference`. When the researcher names a tool without
      its model, such as "Claude", ask which model it was. Use the template named "Other" only
      when they don't know.
   5. Code, data or formal proofs that go with the paper: their links.
   6. For a new version only: notes on what changed.
   7. The attestation, word for word: "I am an author of this work or am authorized to submit it
      on behalf of an organization on its byline." Set `attested` only when the researcher says
      yes.

   Hub reads the title and abstract from the paper. Set them only when the researcher asks to
   change them.
5. **Write the answers.** Write them as JSON, in the format in
   [references/answers.md](references/answers.md), to a file outside the paper folder, such as a
   temporary directory. A file inside the folder would be sent with the paper. Then run
   `valency init --answers <file> --json`. If it exits 1 with `answers_invalid`, each
   `error.errors[].path` names a field. Ask the researcher about each one, fix the file and run it
   again.
6. **Check.** Run `valency check --json`. Show the researcher which files will be sent and which
   are left out. A file they want left out goes in `.hubignore`, which takes `.gitignore` patterns.
   Fix each `error.errors[].path` with the researcher, as in step 5.
7. **Submit.** Run `valency submit --yes --json --wait 90s`. Read `status` in the JSON:
   - `finalized`: go to step 8.
   - `unchanged`: nothing changed since the last submission. Tell the researcher, and give them
     `review_url`.
   - `incomplete` (exit 75): see "Exit 75" below.
   - `failed`: Hub couldn't read the paper. See "A submission that failed" in
     [references/errors.md](references/errors.md).
   - an `error` object (exit 1): look up `error.code` in
     [references/errors.md](references/errors.md).
8. **Hand over.** Give the researcher `review_url`. Tell them to open it, choose **Preview how it
   reads**, and then **Publish this version** when it looks right. For a PDF, the full preview can
   take a few more minutes to appear at the same link.

## Exit 75

Exit 75 means the command stopped before it finished, and running it again continues from where it
stopped. It is not a failure. It happens when Hub is still reading the paper at the end of
`--wait`, and when Hub asks the CLI to slow down.

- If the JSON has a `next` field, do what it says.
- Otherwise run the same command again, unchanged. If the message asks you to wait first, wait that
  long.
- A run that continues never sends the paper twice.
- If it still exits 75 after about 10 minutes, stop. Give the researcher `review_url`, and tell
  them to run `valency submit` again later.
