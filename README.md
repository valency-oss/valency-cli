# valency-cli

`valency` submits a paper to [Valency Hub](https://hub.valency.io) from the folder it lives in.

```text
valency init                answer the submission questions; writes valency.toml
valency submit --dry-run    list the files, check valency.toml with Hub, say what submit would do
valency submit              submit the folder; run it again to finish a stopped submit
valency status              say where the paper stands on Hub; changes nothing
```

Each of these takes the paper's folder as an optional last argument, `DIR`, and then runs as if
started there: `valency submit works/ice-trends`. File flags such as `--answers` still resolve from
the folder you run `valency` in.

Interactive `valency init` opens with a compact Valency wordmark, the verified account,
and the working folder. `init --answers`, `--json`, `submit`, and `status` skip the header;
missing-token errors give connection instructions directly. Bare `valency` shows command help.
The interview is split into five sections, with space between questions and keyboard hints:
use the arrow keys to move, Space to toggle multiple choices, and Enter to continue.
Short menus have no text cursor. Longer lists have a labeled search field; field search
matches names and domains, and selected fields stay selected across searches. Ctrl U
clears a search. Completed choices collapse to a single answer line. Esc offers to stop the interview. Activity indicators show what Hub is doing and
how long the current operation has taken. Smaller terminals get shorter option lists and help text that wraps to fit.

Short decisions use boxed choices, with a stronger border on the focused option. AI
contributions use a CRediT role grid: arrows move, Space selects roles, Enter searches
for a model to add, A applies a model to all available roles, R removes a model from
the focused role. Continue is the last grid tile: reach it with the arrows and press Enter
(or use Tab to jump to it). D also finishes when a model is
assigned. Unassigned roles are optional. Continue without AI contributions (or N) explicitly
records no AI use when nothing is assigned.
Several models can share a role; adding the same model again merges its roles.

Set `NO_COLOR=1` to turn off colors. `TERM=dumb` disables the banner and animations. Redirected
stderr stays plain, and `--json` continues to write only machine-readable results to stdout.

Prepare the byline separately when that is easier:

```sh
valency authors draft                     # extract the LaTeX byline using Hub
valency authors import ../authors.json    # import a JSON array or {"authors": [...]}
valency authors show                      # inspect the saved byline; --json for scripts
valency init                              # confirm the saved byline in the Authors section
```

Drafting and importing replace only `[[authors]]` in `valency.toml`, preserving other answers and
its Hub pointer. `draft` and `import` ask before replacing a saved byline; use `--yes`
for automation. Import accepts `-` for stdin and uses the same author format as
`init --answers`. Drafting needs a Hub token; importing and showing authors work offline.
A file containing only the author draft can go straight into `init`. A complete saved
byline needs one confirmation; incomplete entries go through the existing editor.

The CLI is a release candidate. It works with a Hub that has the CLI turned on: staging now,
and production from general availability. `valency init` asks the submission questions and writes
`valency.toml`. For an agent, `valency init --questions --json` prints what Hub accepts and the
drafted author list, and writes nothing. `valency submit --dry-run` lists the files `submit` will
send and the archive's SHA-256, asks Hub whether it accepts `valency.toml`, and says what `submit`
would do, without writing or uploading anything; it exits 1 and names each field Hub refuses. Hub
reads the paper only after the upload, so a dry run can't catch a duplicate or a paper Hub can't
parse. `valency submit` sends the folder, and `valency skill` and `valency skill install` give
agents the same flow.

`submit` sends the folder as a tar.gz. It leaves out hidden files (`.git/`, `.env`), anything
matched by a `.gitignore` or `.hubignore` in the folder (even when the folder is not a git
repository), symlinks, and `valency.toml`. The archive depends only on file paths and contents,
so an unchanged folder always has the same SHA-256. A file over 100 MiB, or an archive over 50 MiB,
stops the command with an error.

Hub reads the paper as LaTeX when a `.tex` file has both `\documentclass` and `\begin{document}`
in its first 64 KiB, taking the shortest path when several do. With no `.tex` files, it reads the
folder's only PDF, when that PDF is at the top level. To choose the file yourself, pass one of:

- `--pdf FILE`: send only that PDF, and have Hub read it. It works with any Hub.
- `--tex FILE`: send the folder as usual, and have Hub read that file as the LaTeX main file.

`FILE` is a path inside the folder, not a symlink, hidden or in a symlinked folder. `--pdf` may
name a PDF that a `.gitignore` or `.hubignore` lists, such as `build/main.pdf`, and
`submit --dry-run` says it is sent anyway; a `--tex` file must be one the folder archive holds. Set
`pdf = "…"` or `tex = "…"` in `valency.toml` to make the choice stick; a flag overrides it for one
run. `valency init` asks only when the folder could be read more than one way, and
`valency submit --dry-run` says how Hub will read it. Switching between `--pdf` and the folder
changes the archive, so `submit` asks to send a new version. Choosing another main file for files
Hub already has changes nothing on Hub; change a file first.

## Install

macOS and Linux:

```sh
curl -fsSL https://hub.valency.io/install.sh | sh
```

Windows (PowerShell):

```powershell
powershell -ExecutionPolicy ByPass -c "irm https://hub.valency.io/install.ps1 | iex"
```

The installer puts `valency` in `~/.local/bin` (`%USERPROFILE%\.local\bin` on Windows) and adds that
folder to your `PATH`. Open a new terminal, then run `valency --version`.

- To install a specific version, use the installer from its release:
  `curl -fsSL https://github.com/valency-oss/valency-cli/releases/download/vX.Y.Z/valency-installer.sh | sh`.
- To install somewhere else, set `VALENCY_INSTALL_DIR`. To leave your shell profiles unchanged, set
  `VALENCY_NO_MODIFY_PATH=1`.
- To update, run `valency upgrade`. It runs the latest stable release's installer into the
  folder `valency` is in. It never moves to a release candidate: to change release candidates, run
  that release's installer. Once a day, at a terminal, `valency` also checks for a new release and asks
  `Update now? [Y/n/s]`; `s` skips that version. It never asks with `--json` or `--yes`, without a
  terminal, or in CI. If you installed `valency` some other way, update it that way.
- To uninstall, delete `~/.local/bin/valency` and `~/.config/valency/`, and remove the
  `. "$HOME/.config/valency/env.sh"` line from your shell profiles. If you use fish, also delete
  `~/.config/fish/conf.d/valency.env.fish`. On Windows, delete
  `%USERPROFILE%\.local\bin\valency.exe`, `valency.exe.old` beside it if an update left one,
  `%LOCALAPPDATA%\valency\` and `%APPDATA%\valency\`, and remove `%USERPROFILE%\.local\bin` from
  your user `Path` if nothing else uses it.

The shell installer checks the download against the SHA-256 recorded in the release, but only when
`sha256sum` is installed; without it, the installer says it skipped the check. The PowerShell
installer does not check. Platform archives have a GitHub artifact attestation from v0.1.0-rc.3
on. Earlier releases were made while the repository was private and have none. To check an
archive you downloaded:

```sh
gh attestation verify valency-x86_64-pc-windows-msvc.zip --repo valency-oss/valency-cli
```

## Token

1. In Hub, open Settings > Access tokens and create a token. Leave "Submit papers" on.
2. Add the token to your shell profile (`~/.zshrc` or `~/.bashrc`):

   ```sh
   export VALENCY_TOKEN=<token>
   ```

   On Windows, save it for your user in PowerShell:

   ```powershell
   [Environment]::SetEnvironmentVariable("VALENCY_TOKEN", "<token>", "User")
   ```

3. Open a new terminal.

## Quick start

```sh
cd path/to/your-paper
valency init                # answer the questions; writes valency.toml
valency submit --dry-run    # see which files go in, whether Hub accepts the answers, and what submit would do
valency submit              # upload, wait for Hub's parse, save the answers; prints the link to publish
```

`valency submit` ends with a finalized draft on Hub; you preview and publish it at the link it
prints. If a run stops (Ctrl-C, `--wait`, a closed laptop), run `valency submit` again: it asks
Hub where the submission stands and does only what is missing. It keeps its place in the `[hub]`
table of `valency.toml`. Delete that table to submit the folder as a new paper. When the folder
changes after a submission, the next run asks to submit it as a new version; `--yes` answers yes.

## Agents

An agent such as Claude Code or Codex can submit the paper for you. It asks you the same
questions in conversation and runs the commands. It never sees your token.

```sh
valency skill install            # adds the skill to .agents/skills and .claude/skills here
valency skill install --global   # or to ~/.agents/skills and ~/.claude/skills
valency skill                    # prints the skill, for an agent that hasn't installed it
```

Then ask your agent to "submit this paper to Valency". Running `valency skill install` again
replaces the skill with the one for your CLI's version.

When Hub thinks the paper may duplicate one already on Hub, the agent shows you the matching
paper and asks whether this is a new version of it, a different paper, or that paper. It then
answers for you with `--answer-duplicate`. You can also answer on Hub, at the link it gives you.

## Automation and CI

`valency` runs without a terminal, so a CI job or a script can submit the paper. Publishing still
happens on Hub: the run ends with a draft waiting for the researcher's approval, at the
`review_url` it prints.

- **Token.** Create a token in Hub with only "Submit papers" on, and store it as a CI secret
  that the job reads as `VALENCY_TOKEN`.
- **Answers.** Commit `valency.toml`, or write it in the job with
  `valency init --answers - --yes --json < answers.json`. Keep `answers.json` out of the folder
  you submit.
- **Attestation.** `attested = true` is the researcher's confirmation that they are an author of
  the paper or are authorized to submit it. The person who sets up an unattended run gives it by
  setting the run up.
- **Co-author emails.** Hub needs every co-author's email, and `submit` sends only what
  `valency.toml` holds. An unattended run can't ask for one, so put them in `valency.toml` or
  `answers.json` in advance; an agent writing the answers can copy known emails from the author
  book, which `valency init --questions --json` shows. Otherwise Hub refuses the answers, and the
  error's `who` is `researcher`.
- **Submit** with `valency submit --yes --json --wait 10m`. `--yes` answers submit's question,
  and `--json` prints one result object.
- **Hub's duplicate question.** When Hub thinks the paper may duplicate one already on Hub,
  `submit` exits 2 with `confirmation_needed`, `reason` `integrity_response_required`, and the
  paper Hub matched in `match`. `--yes` never answers it. Answer on the next run with
  `--answer-duplicate new-version|different-work|request-work --duplicate-work <match.work.id>`,
  plus `--duplicate-note "<how it differs>"` where `allowed_answers` says a note is needed. A job
  that always sends updates of the same paper can pass
  `--answer-duplicate new-version --duplicate-work <id>`: it answers only a question about that
  paper. Or the researcher answers on Hub, at `review_url`, and the job runs again. At a
  terminal, `submit` shows the match and asks.
- **Exit codes.** 0: finalized or unchanged. 1: failed; the JSON's `next` and `who` say what to
  do. 2: a usage error. 75: not finished yet; run the same command again in the same folder,
  after the wait `next` names. It resumes from the `[hub]` table it wrote.
- **Updates.** The daily update check stays quiet when `CI` is set, as it is on GitHub Actions,
  or with `--json`, `--yes` or `VALENCY_NO_UPDATE_CHECK`.

- **Status.** `valency status --json` reads where the paper stands without changing anything:
  `status` is `processing`, `in_review`, `failed` and so on, with `review_url`. Once `submit` has
  finalized, `[hub]` names the paper, and `status` reports `on_hub`: Hub's CLI API doesn't yet say
  whether that version is published, so report `submit`'s own `review_url`. It exits 0 whenever
  Hub answers, and 1 when Hub doesn't have the paper `[hub]` names.

A job that runs again should send a new version of the same paper, not a new paper. Either:

- (a) submit once, then commit `valency.toml` with the `[hub]` table `submit` wrote, or
- (b) pass the paper's work id on each run: `valency submit --work <id> --yes --json`. It needs no
  `[hub]` table, and exits 2 (`work_mismatch`) when `valency.toml` names another paper. It never
  falls back to a new paper: a removed paper stops it with `work_removed`, and a work id this
  token can't see fails with Hub's own error.

Submit from a clean staging folder that holds only `valency.toml` and what the paper needs, such
as the built PDF or the sources. Don't submit a checkout or its `build/` folder directly: stale
files there go to Hub with the paper.

A minimal GitHub Actions job. It installs a pinned release with that release's installer, into a
folder it adds to the job's `PATH`.

```yaml
name: Submit the paper to Valency Hub
on: workflow_dispatch

jobs:
  submit:
    runs-on: ubuntu-latest
    env:
      VALENCY_VERSION: v0.1.0-rc.3
    steps:
      - uses: actions/checkout@v4
      - name: Build the paper
        uses: xu-cheng/latex-action@v3
        with:
          root_file: main.tex
      - name: Install valency
        shell: bash
        env:
          VALENCY_INSTALL_DIR: ${{ runner.temp }}/bin
          VALENCY_NO_MODIFY_PATH: 1
        run: |
          curl -fsSL "https://github.com/valency-oss/valency-cli/releases/download/$VALENCY_VERSION/valency-installer.sh" | sh
          echo "$VALENCY_INSTALL_DIR" >> "$GITHUB_PATH"
      - name: Stage what Hub gets
        run: |
          mkdir "$RUNNER_TEMP/paper"
          cp valency.toml main.pdf "$RUNNER_TEMP/paper/"
      - name: Submit
        working-directory: ${{ runner.temp }}/paper
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
        run: |
          for attempt in 1 2 3; do
            status=0
            valency submit --yes --json --wait 10m || status=$?
            [ "$status" -ne 75 ] && exit "$status"
            sleep 120  # 75 can mean Hub is rate limiting; its next step says to wait
          done
          exit 75
```

A repository that holds several papers can submit each from its root, with the paper's folder as
`DIR`. Each folder keeps its own `valency.toml`, ignore files and `[hub]` table:

```yaml
jobs:
  submit:
    runs-on: ubuntu-latest
    strategy:
      matrix:
        paper: [works/ice-trends, works/tide-engines]
    steps:
      # checkout, build and install valency as above, then stage the paper's folder
      - run: valency submit "$STAGED/${{ matrix.paper }}" --yes --json --wait 10m
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
          STAGED: ${{ runner.temp }}/papers
      - run: valency status "$STAGED/${{ matrix.paper }}" --json
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
          STAGED: ${{ runner.temp }}/papers
```

## Configuration

| Variable                  | Meaning                                                        |
| ------------------------- | -------------------------------------------------------------- |
| `VALENCY_TOKEN`           | Your personal access token from Hub settings. Required.        |
| `VALENCY_HUB_URL`         | The Hub to talk to. Defaults to `https://hub.valency.io`.      |
| `VALENCY_NO_UPDATE_CHECK` | Set to anything to turn off the daily check for a new release. |
| `CI`                      | Set, as CI services do, to turn off the daily check too.       |

## Exit codes

`valency --help` lists the exit codes, and the fields of the error object `--json` prints on a
failure: the next step, whether running the command again can work, and who acts. Each command's
`--help` says what it writes and what it sends to Hub.

## Development

The toolchain is pinned in `rust-toolchain.toml`; rustup installs it on the first `cargo` run.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

`tests/agent_workflow.rs` exercises the piped JSON workflow from author import through
question discovery, preparation, dry run, and status against a local fixture Hub.

Releases are built by [dist](https://github.com/axodotdev/cargo-dist) from `dist-workspace.toml`.
`release.yml` differs from what dist generates: its host job copies `dist-manifest.json` into the
GitHub release, which `valency upgrade` reads, and `allow-dirty = ["ci"]` keeps dist from
rewriting it. After changing `dist-workspace.toml`, remove that line, run `dist generate`, put the
copy step back, restore the line, and check the result with `dist plan`, which lists what a
release would contain. To build all five targets without making a release,
run the Release workflow from the Actions tab with the default tag `dry-run`; it still attests
the archives it builds. To publish, set
`version` in `Cargo.toml` to the release version on `main`, then run it with that version as the
tag, for example `v0.1.0`. CI runs the tests on Linux, macOS and Windows for every pull
request.

`contract/cli_v1.openapi.json` is Hub's CLI API, copied from valency-hub's
`api/contracts/`. `contract/VENDORED_FROM` records the commit and the file's SHA-256, and a test
checks it. To take a newer contract, copy the file, update both lines, and run
`cargo xtask gen-wire`, which regenerates `src/hub/wire.rs`. CI fails when `wire.rs` doesn't match
the contract.

`skills/valency/` is the agent skill. The binary embeds it, so `valency skill install` writes the
copy that matches its commands. The skill leaves command facts to `--help`. Tests check that every
`valency` command and flag it names exists, and that every snake_case code or JSON field it names
is in Hub's contract or the CLI's shipped code. CI also runs the Agent Skills validator (`skills-ref`).

## License

MIT
