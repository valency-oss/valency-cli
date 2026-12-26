# CI and AI agents

`valency` runs without an interactive terminal so you can submit paper drafts from GitHub Actions or through a coding agent. Publishing always stays on Valency Hub: every automated run ends with an unpublished draft at `review_url`.

## Submit from GitHub Actions

### 1. Prepare your token and answers

1. On the default Hub, open [Settings > Access tokens](https://hub.valency.io/settings#access-tokens). If you use a custom `VALENCY_HUB_URL`, open **Settings > Access tokens** on that Hub instead. Create a token with **Submit papers** enabled.
2. Add it to your repository secrets as `VALENCY_TOKEN`. Keep `init --questions --json` output out of CI logs because it can include author emails.
3. Commit `valency.toml` with all required fields, including `attested = true` and every co-author's email.
   - Everyone who can read the repository can read those emails, so do this only in a private one. In a Git repository, `valency` adds `valency.toml` to `.gitignore`. Run `git add -f valency.toml` once to commit it anyway; from then on, `valency` leaves `.gitignore` as it is. To keep the emails out of the repository, generate the answers during the job instead, as described below.
   - Setting up an unattended job is your confirmation of the attestation.
   - To have each upload ask for a Valency review and a DOI, add `review_choice = "review_and_doi"` (or `"review_only"`, or `"neither"`). Without it, the job asks for neither and leaves the upload's choice on Hub as it is. `--review-choice` sets it for one run instead. v0.1.0 refuses the key, so pin v0.2.0 or later.
   - If the folder holds a PDF beside the LaTeX source (for example `paper.pdf` at the top with the source in `build/main.tex`, or `main.pdf` or `build/main.pdf` for `main.tex`), set `pdf` or `tex` in `valency.toml`, or pass `--pdf` or `--tex`. Without a choice, `submit` stops with `paper_choice_needed` (exit `2`) before it sends anything, because only you can choose. Prefer submitting PDFs over LaTeX files where possible. A PDF set in `valency.toml` that is older than a `.tex` file stops the job with `pdf_stale` unless you set `stale_pdf` (`allow` or `use_latex`) or pass `--stale-pdf allow` or `--stale-pdf use_latex`; build the PDF in the job to keep it current. `stale_pdf` needs v0.3.0 or later.
   - If you generate answers during the job instead of committing `valency.toml`, run `valency init --answers - --yes --json < answers.json` and keep `answers.json` outside the paper folder so it is not uploaded.

### 2. Link repeated runs to the same work

To make subsequent workflow runs submit new versions instead of creating duplicate works, choose one of two options:

- Submit once locally, then commit the `[hub]` table that `valency submit` wrote to `valency.toml`.
- Pass `--work <WORK_ID>` on every CI run (`valency submit --work "$WORK_ID" --yes --json --wait 10m`). `--work` requires no `[hub]` table, fails with `work_mismatch` (exit `2`) if `[hub]` names a different paper, and never creates a new paper if the work was removed.

To give each new version its own notes without editing `valency.toml`, pass `--version-note "TEXT"` (at most 2000 characters). It replaces `version_notes` in `valency.toml` for that run only and does not write the file. The workflow below takes the notes as a `workflow_dispatch` input.

### 3. Add the workflow

Stage only `valency.toml` and the files Hub needs in a clean directory so build logs or checkout files are not uploaded. Pin `VALENCY_VERSION` to a specific release tag and retry on exit code `75`. A rerun after `75` continues the same upload, including when Hub didn't confirm the review choice (`review_choice_unconfirmed`).

```yaml
name: Submit paper to Valency Hub
on:
  workflow_dispatch:
    inputs:
      version_note:
        description: What changed in this version
        required: true

jobs:
  submit:
    runs-on: ubuntu-latest
    env:
      VALENCY_VERSION: v0.3.0
    steps:
      - uses: actions/checkout@v4
      - name: Build paper
        uses: xu-cheng/latex-action@v3
        with:
          root_file: main.tex
      - name: Install valency
        shell: bash
        env:
          VALENCY_INSTALL_DIR: ${{ runner.temp }}/bin
          VALENCY_NO_MODIFY_PATH: 1
          VALENCY_NO_SKILLS: 1
        run: |
          curl -fsSL "https://github.com/valency-oss/valency-cli/releases/download/$VALENCY_VERSION/valency-installer.sh" | sh
          echo "$VALENCY_INSTALL_DIR" >> "$GITHUB_PATH"
      - name: Stage paper files
        run: |
          mkdir "$RUNNER_TEMP/paper"
          cp valency.toml main.pdf "$RUNNER_TEMP/paper/"
      - name: Submit draft
        working-directory: ${{ runner.temp }}/paper
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
          VERSION_NOTE: ${{ inputs.version_note }}
        run: |
          for attempt in 1 2 3; do
            status=0
            valency submit --yes --json --wait 10m --version-note "$VERSION_NOTE" || status=$?
            [ "$status" -ne 75 ] && exit "$status"
            sleep 120
          done
          exit 75
```

Because GitHub Actions sets `CI=true`, `valency` disables the daily update check automatically.

### Submit multiple papers from one repository

Use a matrix and pass each paper folder as the `DIR` argument. Each folder keeps its own `valency.toml`, `.hubignore`, and `[hub]` table:

```yaml
jobs:
  submit:
    runs-on: ubuntu-latest
    strategy:
      matrix:
        paper: [works/ice-trends, works/tide-engines]
    steps:
      # Checkout, build, install valency, and stage each paper folder under $RUNNER_TEMP/papers.
      - run: valency submit "$STAGED/${{ matrix.paper }}" --yes --json --wait 10m
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
          STAGED: ${{ runner.temp }}/papers
      - run: valency status "$STAGED/${{ matrix.paper }}" --json
        env:
          VALENCY_TOKEN: ${{ secrets.VALENCY_TOKEN }}
          STAGED: ${{ runner.temp }}/papers
```

### Handle the weekly review limit in CI

If Hub has taken its weekly allowance of Valency reviews, `valency submit` exits `1` with `code: "review_limit_reached"` before it finalizes. The upload stays open on Hub, and the error has `next_review_at` and `review_url`. Only the `valency.toml` that run wrote names that upload. A later job from a fresh checkout doesn't continue it, and Hub refuses the same files while it is open. Finish the upload on Hub at `review_url`, where you can ask for the review again after `next_review_at`, or discard it there, then run the job again. To finalize without a review from CI instead, rerun with `--review-choice neither` before the staged copy is gone.

### Wait for Valency's review in CI

When `submit` asked for the review, its JSON has `review_choice.review_requested: true` and `work_id`. In the same checkout, `valency.toml`'s `[hub]` table names the paper, so wait with:

```sh
valency reviews status --wait 20m --json
```

From another checkout, add `--work "$WORK_ID"`, and `--request` with `review_choice.review_request_id` when it is set. Once `target.work_version_id` is set, use it as `--version`. For an upload, use `--submission` with `target.submission_id`.

Exit `0` means the review is ready, `1` that it won't arrive (`status` says why, or an `error` object when Hub refused the read), and `75` that the wait stopped early. Follow `next` and `who`. Repeat only if `retry` is true, keeping the exact target and `--request` when `request.id` is set.

Keep review files out of the checkout: the paper folder's files can be packed into the next submission. Write them to the runner's temporary folder:

```sh
REVIEWS="$RUNNER_TEMP/valency-reviews"
mkdir -p -m 700 "$REVIEWS"
valency reviews show --version "$VERSION_ID" --json > "$REVIEWS/review.json"
```

A full read holds the review's findings, including requested changes that stay with the author team, and the researcher's replies. Before you upload it as a job artifact, check who can download the repository's artifacts (on a public repository, anyone can) and set a short retention, such as `retention-days: 7`. Otherwise keep it out of artifacts and logs.

Give each response a UUID once and keep it with the job, so a rerun replays rather than posting twice. Keep the batch file in the same private folder:

```sh
valency reviews respond --version "$VERSION_ID" --batch "$REVIEWS/replies.json" --json
```

If the batch exits `75`, or an entry is `uncertain`, run the same command with the same file. On exit `1`, the batch's `next` and `who` come from the entry it stopped at. `valency reviews done --seen-review ... --yes` records that every listed review was read and responses are finished, clearing Hub's Publish/DOI gate.

### Handle Hub duplicate prompts in CI

If Hub detects a possible duplicate before finalizing, `valency submit` exits `2` with `code: "confirmation_needed"` and `reason: "integrity_response_required"`. `--yes` never answers this prompt.

To resolve it:

- Answer on Hub at the `review_url` printed in the JSON output, then rerun the job.
- Or rerun with `--answer-duplicate` and `--duplicate-work <match.work.id>`:
  - `--answer-duplicate new-version --duplicate-work <id>`. This always submits as a new version of that paper, so it is safe to pass permanently in a job dedicated to one work.
  - `--answer-duplicate different-work --duplicate-work <id> --duplicate-note "<how it differs>"`.
  - `--answer-duplicate request-work --duplicate-work <id> --duplicate-author <N> --duplicate-note "<note>"`.

---

### Compare review rounds

To find the exact versions to compare, list the paper's history from any checkout:

```sh
valency versions --work "$WORK_ID" --json |
  jq -r '.versions[] | [.created_at, .lifecycle, .review_status, .work_version_id] | @tsv'
```

Read each selected round with `valency reviews show --version "$VERSION_ID" --json`. Keep the version UUID with the findings so a later upload cannot change which draft a reply targets.

## Use `valency` with AI agents

`valency` ships with two built-in skills for coding agents such as Claude Code and Codex:

- `valency` submits a paper or a new version, and waits for, reads and responds to its review.
- `valency-review-loop` repeats the review until nothing major is left. See [Repeat the review with an agent](#repeat-the-review-with-an-agent).

### Install the skills

The `curl` and PowerShell installers put both skills in `~/.agents/skills` and `~/.claude/skills`, so agents have them in all your projects. `valency upgrade` updates them. Neither replaces a skill of the same name that `valency` didn't install. To skip this, set `VALENCY_NO_SKILLS=1` when you install or upgrade.

If you installed `valency` another way, such as with Nix, or want to replace a skill the installer left alone, run:

```sh
valency skill install --global
```

To add the skills to one project, for example to share them with co-authors, run this in your paper repository:

```sh
valency skill install
```

This writes both skills into `.agents/skills` and `.claude/skills` there.

To print the skills for an agent that does not read skill directories, run the command below. It prints the `valency` skill's `SKILL.md`, then each other file after a `<!-- path -->` line; `valency skill --json` lists every file under `files`.

```sh
valency skill
```

`valency upgrade` doesn't touch the skills in a project. Run `valency skill install` there again after upgrading, so they match your CLI version.

### How the agent workflow works

1. Export `VALENCY_TOKEN` in your shell before starting your agent. The agent runs `valency` commands in your shell and never reads or prints your token.
2. Ask the agent to submit your paper to Valency Hub.
3. The agent runs `valency init --questions --json` to read Hub's allowed licenses, fields, topics, AI templates, review/DOI choices, paper candidates, and author draft.
4. When you are present (the default), the agent asks you for each decision in conversation, including the Valency review and DOI, writes a temporary JSON answers file outside the paper folder, runs `valency init --answers <file> --json`, and deletes the temporary file once `valency init` succeeds.
5. The agent runs `valency submit --dry-run --json` to show you what will be sent, then runs `valency submit --json --wait 90s`.
6. When `submit` returns `finalized`, the agent hands you `review_url` to preview and publish on Hub, and says what Hub saved for the review and DOI (`review_choice`).
7. If you asked for Valency's review, the agent can wait for it with `valency reviews status --json --wait 20m`, summarize it with `valency reviews show --json`, draft and post replies (`valency reviews respond`), and mark responses done (`valency reviews done`) — confirming with you along the way unless you ask it to handle the review directly.

### Repeat the review with an agent

Ask the agent to run the review loop on your paper. Each round, it waits for Valency's review, checks every finding against your source and data, fixes and rebuilds the paper, replies to every finding, and submits the new version.

- **What you allow by asking:** the agent posts replies to Valency's reviews and sends new versions of that paper without asking each time. It still asks you before it weakens a claim in the title, abstract or conclusions, about facts only you know, and whether your AI-use answers still hold.
- **When it ends:** at a review with no critical or major findings, apart from those it checked and disputed. Each review usually brings new findings, so after every third one the agent shows you the trend and asks whether to go on.
- **Publishing stays with you:** the agent asks whether you want to publish, marks responses done only after you say you read the review, and gives you `review_url`.

Each round counts toward your weekly allowance of Valency reviews.

### Prepare authors separately for scripts or agents

To populate `[[authors]]` before running `valency init`:

```sh
valency authors import ../authors.json --yes --json
valency authors show --json
```

`authors import` also reads from stdin when you pass `-`.

### Error handling contract for automation

For `--json`, read `next`, `retry`, and `who` from `error` when present, otherwise alongside `status`. Invalid flags can exit 2 with only stderr.

- When `who` is `"researcher"`, stop and report `next` (and `review_url` if present) to the user.
- When `retry` is `true`, wait for the interval in `next` and run the same command again. Check `retry`, not only the exit code: exit `75` with `retry` `false` (`review_write_uncertain`) means follow `next` instead of rerunning unchanged.
- When `retry` is `false`, fix the cause described in `next` before rerunning.
