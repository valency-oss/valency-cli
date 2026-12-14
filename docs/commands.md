# Command reference

All commands accept `--json` and `-h` (`--help`). The top-level `valency` command also accepts `-V` (`--version`).

## Global options

| Flag | Description |
| --- | --- |
| `--json` | Write one JSON object to stdout. Human-readable progress and errors still go to stderr. |
| `-h`, `--help` | Print help text for the command. |
| `-V`, `--version` | Print the `valency` version. Supported on the top-level `valency` command only. |

Commands that operate on a paper folder (`init`, `authors`, `submit`, `status`) accept an optional `[DIR]` argument at the end. When `DIR` is provided, `valency` runs as if started in `DIR`. File flags such as `--answers FILE` and `authors import FILE` still resolve relative to your current working directory.

---

## `valency init`

Ask the submission questions, validate answers with Hub, and write `valency.toml`.

```sh
valency init [OPTIONS] [DIR]
```

### Options

| Flag | Description |
| --- | --- |
| `--answers <FILE\|->` | Read answers as JSON from `FILE`, or from stdin with `-`, instead of asking interactively. |
| `--yes` | Overwrite an existing `valency.toml` without prompting. Preserves the `[hub]` table. |
| `--questions` | Print Hub reference lists, your author draft, and paper candidates without writing any files. Conflicts with `--answers` and `--yes`. |
| `--pdf <FILE>` | With `--questions`, draft authors as if `FILE` (a path inside `DIR`) is the paper. Conflicts with `--tex`. |
| `--tex <FILE>` | With `--questions`, draft authors from `FILE` (a path inside `DIR`) as the LaTeX main file. |

### Behavior

- Without `--answers`, `valency init` runs an interactive interview at a terminal.
- If Hub rejects answers during an interactive run, `valency init` saves them to `.valency-answers.json` in the folder. Running `valency init --answers .valency-answers.json` removes that file once `valency.toml` is written.
- `valency init` adds confirmed authors to your local author book (`~/.config/valency/authors.json` on macOS and Linux, `%APPDATA%\valency\authors.json` on Windows).
- The interview asks for the Valency review and DOI (`review_choice`). It suggests a review and a DOI, or the choice in the `valency.toml` it replaces. With `--answers`, `valency.toml` gets `review_choice` only when the answers include it.
- With `--questions --json`, `valency init` outputs `{"reference": {...}, "draft": {...}, "paper": {...}, "review_choice": {"options": [...], "suggested": "..."}}`. `suggested` is the choice in the existing `valency.toml`, or `review_and_doi`.
- When the folder holds the PDF built from the LaTeX main file (see [Main-file selection](valency-toml.md#the-pdf-built-from-the-latex-main-file)), the interview asks which file is the paper, with the PDF first and selected, because Hub reads PDFs more reliably than LaTeX source. It drafts the author list from the LaTeX main file even when you choose the PDF. With `--questions --json`, `paper.candidates` lists that PDF first, with `"recommended": true`, and `paper.ambiguous` is `true`. `--pdf` naming that PDF drafts the authors from its main file.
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
| `--stale-pdf <WHAT>` | What to do when the PDF to send is older than a `.tex` file in the folder: `ask`, `latex`, `stop`, or `pdf`. Replaces `stale_pdf` in `valency.toml` and in your config file for this run, and does not write `valency.toml`. See [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source). |
| `--version-note <TEXT>` | Version notes (what changed) for this run, shown with the version on Hub. Replaces `version_notes` in `valency.toml` for this run only and does not write `valency.toml`. Applies to any version, including the first. With `--dry-run`, Hub checks it with the other answers. Exits `1` (`answers_invalid`) before contacting Hub if it is empty after trimming or longer than 2000 characters. |

### Which file is the paper

With no `pdf` or `tex` in `valency.toml` and no `--pdf` or `--tex`, a folder that holds the PDF built from the LaTeX main file needs your choice. At a terminal, without `--yes` or `--json`, `submit` asks which file is the paper, with the PDF first and selected, and saves the answer as `pdf` or `tex` in `valency.toml`. Any other run stops with exit `2` and `paper_choice_needed` before it contacts Hub. Its `--json` error lists both files in `candidates`, the PDF with `"recommended": true`.

When the PDF it would send is older than a `.tex` file in the folder, `stale_pdf` decides whether `submit` asks, sends the LaTeX source, stops with exit `2` and `pdf_stale`, or sends the PDF anyway. `--pdf FILE` skips this check. See [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source).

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
- `finalized`: includes `review_url`, `work_id`, `submission_id`, `finalized_by`, and `review_choice`. `review_choice` is what Hub saved on the upload, `{"review_requested": bool, "doi_requested": bool, "review_request_id": string | null, "source": "flag" | "valency_toml"}`, or `null` when this run confirmed no choice. `source` says where the choice came from; a `--json` run never asks, so it is never `"prompt"` there.
- `unchanged`: includes `title` and `linked: true` when Hub already held the same files as one of your papers and linked the folder to it.
- `failed` and `incomplete`: include `next`, `retry`, and `who` alongside `status` (plus `review_url` when available). `failed` also includes a `failure` object.
- With `--dry-run --json`: `status` is `"ready"`, with `archive` (`sha256`, `size`, `files`, `skipped`), `plan` (action, confirmation flag, message), `paper` (`format`, `main_file`, `chosen_by`, `applies`, `warnings`, `proposed`, `stale`), and `review_choice` (`choice`, `source`, `applies`, `message`). `source` is `"flag"`, `"valency_toml"`, or `null` when there is no choice; a dry run never asks. `review_choice.applies` is `true` when there is a choice and the plan sends the answers. `paper.proposed` is `{"pdf", "tex", "message"}` when `submit` would ask which file is the paper, or `null`. `paper.stale` is `{"pdf", "newer_tex", "setting", "setting_from", "message"}` when the PDF is older than its source, or `null`; `setting_from` is `"flag"`, `"valency_toml"`, `"config"`, or `"default"`. With `stale_pdf` set to `latex`, the dry run lists the folder that `submit` would send instead.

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

## `valency skill`

Print or install the embedded agent skill (`SKILL.md`). Sends nothing to Hub.

```sh
valency skill
valency skill install [--project | --global]
```

| Flag | Description |
| --- | --- |
| `--project` | Install into `.agents/skills/valency` and `.claude/skills/valency` in the current folder. This is the default. Conflicts with `--global`. |
| `--global` | Install into `~/.agents/skills/valency` and `~/.claude/skills/valency`. |

Running `valency skill install` again overwrites the installed skill with the copy embedded in your current `valency` version.

---

## `valency upgrade`

Update `valency` to the latest stable GitHub release using the installer recorded in its install receipt. Sends nothing to Hub.

```sh
valency upgrade [--json]
```

- Updates only to stable releases. Never moves to a release candidate.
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

| Variable | Description |
| --- | --- |
| `VALENCY_TOKEN` | Personal access token from Hub **Settings > Access tokens** with **Submit papers** enabled. Required for Hub commands. |
| `VALENCY_HUB_URL` | Base URL for Hub. Defaults to `https://hub.valency.io`. |
| `VALENCY_NO_UPDATE_CHECK` | Set to any non-empty value to disable the daily update check. |
| `CI`, `BUILD_NUMBER`, `RUN_ID` | When any of these is non-empty, disables the daily update check. (The check is also skipped when stdin, stdout, or stderr is not a terminal, or with `--json` or `--yes`.) |
| `VALENCY_INSTALL_DIR` | Target folder used by the install script. |
| `VALENCY_NO_MODIFY_PATH` | Set to `1` during installation to leave shell profiles unchanged. |
| `NO_COLOR` | When present with any value, disables ANSI color output. |
| `TERM` | Set to `dumb` to disable banners and terminal animations. |

---

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success. Submission finalized, unchanged, dry run passed, or status read. |
| `1` | Failure. Check the error message or JSON `error.code`. |
| `2` | Usage error. Covers invalid flags, `dir_invalid`, `paper_file_invalid`, `archive_empty`, `work_mismatch`, `duplicate_answer_invalid`, and prompts that require a terminal (`not_a_terminal`, `valency_toml_exists`, `confirmation_needed`). |
| `75` | Unfinished (`EX_TEMPFAIL`). Triggered by `--wait`, Ctrl-C, a Hub rate limit, an unconfirmed review choice, or an inline CLI update at a terminal. Run the same command again to continue. |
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
