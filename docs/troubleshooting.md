# Troubleshooting

## Token and account errors

On the default Hub, open [Settings > Access tokens](https://hub.valency.io/settings#access-tokens). If you use a custom `VALENCY_HUB_URL`, open **Settings > Access tokens** on that Hub instead.

### `VALENCY_TOKEN` is missing or rejected (`cli_token_missing` or `cli_token_invalid`)

If the CLI reports spaces or invalid characters, copy the token again as a single line without internal whitespace. Otherwise, check that the token belongs to the selected Hub. If you need a new token, enable **Submit papers** and [save it as `VALENCY_TOKEN`](../README.md#connect-to-hub).

### `VALENCY_TOKEN` can't submit papers (`token_permission`)

Turn on **Submit papers** for the current token or set `VALENCY_TOKEN` to one with that permission. If the error includes a hint such as `tok_AbCd…Qex8`, use it to find the token in the list.

### Check access after fixing a token

To check access, run `valency init --questions --json` in an empty folder. It writes nothing. In a paper folder it may send LaTeX excerpts to Hub to draft the author list.

### Missing account profile name

If Hub refuses your submission because your account has no profile name, add your given and family names in Valency Hub **Settings**, then rerun the command.

### Missing co-author email

Hub requires an email address for every co-author in `[[authors]]`. Add `email = "..."` to each co-author entry in `valency.toml` (or in your `--answers` JSON file) and rerun `valency init` or `valency submit`.

## Installation and upgrades

### macOS Gatekeeper blocks a downloaded archive

macOS release binaries are ad-hoc signed and not notarized. Browsers attach a quarantine attribute to downloaded archives, which causes macOS Gatekeeper to block execution.

Install with the `curl` installer instead. [Installation instructions](../README.md#install)

### `pip install valency` installed an empty package

PyPI is not supported yet. `pip install valency` installs a `0.0.1` placeholder with no CLI binary. Remove it (`pip uninstall valency`) and install `valency` with the `curl` or PowerShell installer.

### `valency upgrade` says a package manager installed it

`valency upgrade` updates only a copy that the `curl` or PowerShell installer installed. A copy that Homebrew, pip, uv, pipx, or Nix installed is updated by that package manager. Run the command in the message, for example `brew upgrade valency`. [Command reference](commands.md#valency-upgrade)

### `valency upgrade` does not move to a release candidate

`valency upgrade` installs only the latest stable release and never switches to a prerelease tag. To install a specific release candidate, run that release's installer directly:

```sh
curl -fsSL https://github.com/valency-oss/valency-cli/releases/download/vX.Y.Z-rc.N/valency-installer.sh | sh
```

### Uninstall `valency`

On macOS and Linux (assuming the default install directory):

1. Delete `~/.local/bin/valency` (or `$VALENCY_INSTALL_DIR/valency` if you set a custom path) and `~/.config/valency/`.
2. Remove the `. "$HOME/.config/valency/env.sh"` line from your shell profile (`~/.zshrc`, `~/.bashrc`, or `~/.profile`).
3. If you use fish, delete `~/.config/fish/conf.d/valency.env.fish`.
4. Delete the agent skills: the folders `valency` and `valency-review-loop` in `~/.agents/skills` and `~/.claude/skills`.

On Windows (assuming the default install directory):

1. Delete `%USERPROFILE%\.local\bin\valency.exe` (and `valency.exe.old` if present).
2. Delete `%LOCALAPPDATA%\valency\` and `%APPDATA%\valency\`.
3. Remove `%USERPROFILE%\.local\bin` from your user `Path` if no other tool uses it.
4. Delete the agent skills: the folders `valency` and `valency-review-loop` in `%USERPROFILE%\.agents\skills` and `%USERPROFILE%\.claude\skills`.

## Submission and status issues

### `valency submit` exits `75`

Exit `75` means the command stopped before Hub finished processing. Common causes are hitting `--wait`, pressing Ctrl-C, hitting a Hub rate limit, or accepting an inline CLI update at a terminal.

Wait for the interval printed in the message (one to two minutes if rate-limited), then run `valency submit` again in the same folder. It resumes from the `[hub]` table in `valency.toml`.

### Hub reports a possible duplicate (`integrity_response_required`)

At a terminal, `valency submit` shows the matched paper and asks how to proceed. In non-interactive mode, it exits `2` with `confirmation_needed`.

Resolve it in one of two ways:

- Open `review_url` on Hub and answer the duplicate notice there, then rerun `valency submit`.
- Rerun `valency submit` with `--answer-duplicate` and `--duplicate-work <match.work.id>` (see [Command reference](commands.md#valency-submit)).

### `valency submit` stops with `paper_choice_needed`

A PDF in the folder could be the paper beside the LaTeX main file, or the folder has several PDFs and no `.tex` file, and `valency.toml` sets neither `pdf` nor `tex`. At a terminal, `submit` asks which to send; with `--yes`, `--json`, or no terminal, it stops before sending anything and lists the candidates. Set `pdf` or `tex` in `valency.toml`, or pass `--pdf` or `--tex`. Prefer submitting PDFs over LaTeX files where possible. See [A PDF beside the LaTeX source](valency-toml.md#a-pdf-beside-the-latex-source).

### `valency submit` stops with `pdf_stale`

The PDF it would send is older than a `.tex` file in the folder, so it may not match your source. Rebuild the PDF and run `submit` again. To send it as it is, pass `--stale-pdf allow` (or name it with `--pdf FILE`); to send the LaTeX, pass `--stale-pdf use_latex` or `--tex FILE`. To decide every time, set `stale_pdf` (see [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source)).

### `valency submit` says "nothing changed" after changing `--tex`

`valency submit` checks whether the archive bytes changed. Changing `--tex` without changing any file in the folder leaves the archive unchanged. Edit a file in the paper folder or pass `--pdf` if you intend to send a different artifact.

### `valency status` reports `on_hub` instead of `published`

Once `valency submit` finalizes a draft, `[hub]` stores the work ID and `valency status` reports `on_hub`. `on_hub` means no new submission is currently in progress. The latest version is either awaiting your approval or already published. Open the `review_url` printed by `valency submit` (or check your Hub dashboard) to confirm publication state.

### Nothing in the folder would be sent (`archive_empty`)

`valency submit` and `valency submit --dry-run` exit `2` before any upload when the folder has no files to send. Usually a `.hubignore` or `.gitignore` leaves out every file, as `*` does. Change the ignore file so the paper's files are included, then run `valency submit --dry-run` to check the list. Hidden files and symlinks are never packed, and `valency.toml` is sent separately as the answers, so they don't count.

### Archive exceeds size or file-count limit

Single files over 100 MiB, compressed archives over 50 MiB, and folders with more than 1,000 files or folders (`too_many_files`) are rejected before upload. Run `valency submit --dry-run` to see which files are included, then add large data files, logs, or build outputs to `.hubignore`.

## Reviews

### `valency reviews status --wait` exits `75`

The review wasn't ready when the wait ran out, Ctrl-C stopped it, or Hub was rate limiting or unavailable for a minute. `stop.reason` in the JSON says which. Run the command again. Once `target.work_version_id` names a version, pass it as `--version`, with `--request` and `request.id` when the JSON has one, so it keeps waiting on the same review; before that, during an upload, keep the same target flags, such as `--submission`. A review usually takes a few minutes.

### `valency reviews` says there's no target (`review_target_missing`)

Run it in the paper's folder after `valency submit` has written `valency.toml`'s `[hub]` table, or name the target with `--version`, `--submission` or `--work`.

### A write asks for an exact target (`review_exact_target_required`)

Without a terminal, `reviews respond`, `edit`, `delete` and `done` need `--version` or `--submission`, so a repeated command can't reach a newer draft. Take the id from `target` in `valency reviews show --json`.

### `review_response_changed`

The response changed since its revision was read. Read it again with `valency reviews show --finding <id> --json`, check the change, and run the command with its current `revision`.

### `review_target_moved`

The upload was finalized into a version after you read it. The error's `work_version_id` names that version: check with `valency reviews show --version <id>` whether your write landed, and if not, run it again with `--version <id>` and the same response ids.

### `review_write_uncertain`

Hub's answer to a write was lost, or Ctrl-C stopped the command while the write was out, so it may or may not have landed. `retry` and `next` in the error say which recovery applies:

- A post with `--response-id`, or a `--batch` file: run the same command again, unchanged. The same response id replays the post rather than posting it twice.
- A post without `--response-id` (`response_id_generated: true`): the CLI made the id, so an unchanged command would make another. Run it again with `--response-id` set to the error's `response_id`, and the same `--version` or `--submission`, `--review`, `--finding`, `--status` and reply. The message prints that command without the reply.
- An edit, a delete or the done mark: read the target with `valency reviews show --version <id> --json` and check whether it landed before running anything again.
