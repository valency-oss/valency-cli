# Getting started

In this tutorial, you install `valency`, configure a Hub access token, answer the submission questions for a paper folder, and submit an unpublished draft to Valency Hub.

## Prerequisites

- A Valency Hub account.
- A folder containing a LaTeX project or a PDF.
- A terminal on Linux, macOS, or Windows.

## 1. Install `valency`

Follow the [installation instructions for your platform](../README.md#install), then open a new terminal and run `valency --version`.

## 2. Connect your shell to Hub

Follow [Connect to Hub](../README.md#connect-to-hub) to create a token with **Submit papers** permission and save it as `VALENCY_TOKEN`. Continue in a new terminal.

## 3. Initialize your paper folder

Change into the folder that holds your paper and run `valency init`:

```sh
cd path/to/your-paper
valency init
```

`valency init` verifies your connection to Hub and checks that your token can submit papers. The opening shows which Hub you connected to and the filename of your manuscript. If the folder contains more than one candidate (for example, a LaTeX main file and a top-level PDF), you choose the manuscript first. When a PDF could be the paper that the LaTeX makes, even in an ignored `build/` or `out/` folder or at the folder's top level, `init` offers it first and selects it: prefer submitting PDFs over LaTeX files where possible. Choose "Another file…" to type a path.

When you run `init` again, the picker starts on your saved manuscript. Press Enter to keep it. If you renamed or removed that file, choose its replacement when prompted.

Next, `valency init` walks through five sections:

1. **Publication.** Choose a license and add any related identifiers (such as an existing DOI or URL).
2. **Discovery.** Choose a primary field, optional secondary fields, topics, and keywords.
3. **Contributions.** Record AI tool usage in the CRediT role grid and list any linked code, data, or formal proofs.
   - Use the arrow keys to move across roles.
   - Press `Space` or `Enter` on a role to assign a model.
   - Press `Tab` to jump to **Continue**, or press `N` to record no AI contributions.
4. **Authors.** Review your saved author list if you have one. Otherwise, Valency drafts the list from LaTeX. Authors can't be drafted from a PDF, so for a PDF the list starts with your account name; add your co-authors here, or on Hub before you publish. You can edit names, order, affiliations, and ORCID iDs, and add co-authors. Every co-author requires an email address.
5. **Confirmation.** Confirm that you are an author of the work or are authorized to submit it for an organization on the byline.

When you finish, `valency init` validates your answers with Hub and writes `valency.toml` in the folder. In a Git repository, it also adds the file to `.gitignore`, because it holds author emails. If you don't have the agent skills yet, it offers them once. Then it shows the manuscript, destination, and commands to create a private draft or preview the files first.

## 4. Check what will be sent

Before uploading anything, run a dry run:

```sh
valency submit --dry-run
```

`valency submit --dry-run` prints:

- Every file that will be packed into the archive and the archive's SHA-256 hash.
- How Hub will read the paper (LaTeX main file or PDF).
- Whether Hub accepts your `valency.toml` answers.
- What `valency submit` will do next.

No files are uploaded during a dry run. If the file list includes build artifacts, notes, or large data files that Hub does not need, add them to `.hubignore` and run `valency submit --dry-run` again.

## 5. Submit your draft

Run `valency submit`:

```sh
valency submit
```

`valency submit` packs the folder into a `tar.gz` archive, uploads it to Hub, waits for Hub to parse the paper, saves your metadata, and finalizes the draft. It also writes a `[hub]` table to `valency.toml` that links the folder to your submission and work on Hub.

When the run finishes, `valency submit` prints a review link in your terminal:

```text
Finalized. Preview and publish it on Hub: https://hub.valency.io/submit/continue/<id>
```

If the command stops early (because of Ctrl-C, a network interruption, or a rate limit), run `valency submit` again in the same folder. It asks Hub where the submission stands and completes only the remaining steps.

## 6. Preview and publish on Hub

1. Open the review link printed by `valency submit`.
2. Click **Preview how it reads** to inspect the rendered paper.
3. Click **Publish this version** when you are ready to make the paper public.

The CLI never publishes a paper on its own, and Hub does not send an approval email for CLI submissions.

## Next steps

- Run `valency status` in the same folder to find your paper again. After finalization, it prints a link to the page where you can preview the paper and check its publication status.
- Edit your paper and run `valency submit` again to submit a new version.
- Read [Command reference](commands.md) for all flags and JSON output fields.
- Read [CI and AI agents](ci-and-agents.md) to automate submissions from GitHub Actions or an AI agent.
