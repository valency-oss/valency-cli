# Troubleshooting

## Token and account errors

### `VALENCY_TOKEN` is missing or rejected (`cli_token_invalid`)

Follow [Connect to Hub](../README.md#connect-to-hub) to set a token with **Submit papers** permission. In the same terminal, run `valency init --questions` to check that the CLI can reach Hub.

### `VALENCY_TOKEN` can't submit papers (`token_permission`)

The error names the token as Hub's token list shows it, such as `tok_AbCd…Qex8`. Find that token in Valency Hub **Settings > Access tokens** and turn on **Submit papers** for it, or set `VALENCY_TOKEN` to the token you turned it on for.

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

On Windows (assuming the default install directory):

1. Delete `%USERPROFILE%\.local\bin\valency.exe` (and `valency.exe.old` if present).
2. Delete `%LOCALAPPDATA%\valency\` and `%APPDATA%\valency\`.
3. Remove `%USERPROFILE%\.local\bin` from your user `Path` if no other tool uses it.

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

The folder holds a LaTeX main file and the PDF built from it, and `valency.toml` sets neither `pdf` nor `tex`. At a terminal, `submit` asks which to send; with `--yes`, `--json`, or no terminal, it stops before sending anything. Set `pdf` (recommended: Hub reads PDFs more reliably than LaTeX source) or `tex` in `valency.toml`, or pass `--pdf` or `--tex`. See [Main-file selection](valency-toml.md#the-pdf-built-from-the-latex-main-file).

### `valency submit` stops with `pdf_stale`

The PDF it would send is older than a `.tex` file in the folder, so it may not match your source. Rebuild the PDF and run `submit` again. To send it as it is, pass `--pdf FILE`; to send the LaTeX, pass `--tex FILE`. To decide every time, set `stale_pdf` (see [A PDF older than its source](valency-toml.md#a-pdf-older-than-its-source)).

### `valency submit` says "nothing changed" after changing `--tex`

`valency submit` checks whether the archive bytes changed. Changing `--tex` without changing any file in the folder leaves the archive unchanged. Edit a file in the paper folder or pass `--pdf` if you intend to send a different artifact.

### `valency status` reports `on_hub` instead of `published`

Once `valency submit` finalizes a draft, `[hub]` stores the work ID and `valency status` reports `on_hub`. `on_hub` means no new submission is currently in progress. The latest version is either awaiting your approval or already published. Open the `review_url` printed by `valency submit` (or check your Hub dashboard) to confirm publication state.

### Nothing in the folder would be sent (`archive_empty`)

`valency submit` and `valency submit --dry-run` exit `2` before any upload when the folder has no files to send. Usually a `.hubignore` or `.gitignore` leaves out every file, as `*` does. Change the ignore file so the paper's files are included, then run `valency submit --dry-run` to check the list. Hidden files and symlinks are never packed, and `valency.toml` is sent separately as the answers, so they don't count.

### Archive exceeds size or file-count limit

Single files over 100 MiB, compressed archives over 50 MiB, and folders with more than 1,000 files or folders (`too_many_files`) are rejected before upload. Run `valency submit --dry-run` to see which files are included, then add large data files, logs, or build outputs to `.hubignore`.
