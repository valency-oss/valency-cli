# `valency.toml` and archive packing

`valency init` writes `valency.toml` in your paper folder. You can edit it directly or regenerate it with `valency init --answers <FILE>`.

## `valency.toml` example

```toml
schema_version = 1
license = "CC-BY-4.0"
keywords = ["ocean heat", "argo floats"]
attested = true
review_choice = "review_and_doi"

[fields]
primary = "oceanography"
secondary = ["climatology"]
topics = ["ocean-heat-content"]

[[authors]]
given_names = "Ada"
family_name = "Lovelace"
appears_as = "A. Lovelace"
email = "ada@example.edu"
orcid = "0000-0002-1825-0097"
me = true
affiliations = [{ name = "University of London", country = "GB" }]

[[authors]]
given_names = "Charles"
family_name = "Babbage"
email = "cb@example.org"
affiliations = [{ name = "Analytical Engines Ltd" }]

[[authors]]
organization = "O_7f3k2m9q"

[ai]
none = true

[ancillary]
answer = "no"

[hub]
submission = "7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b10"
work = "0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e"
```

## Schema reference

The same field structure applies to both `valency.toml` and the JSON object passed to `valency init --answers <FILE|->`. Look up valid IDs and slugs with `valency init --questions --json`. Unknown fields are rejected.

| Key | Required | Description |
| --- | --- | --- |
| `schema_version` | Yes | Must be `1`. |
| `pdf` | No | Path inside the folder to a single PDF file. Cannot be combined with `tex`. |
| `tex` | No | Path inside the folder to the LaTeX main file. Cannot be combined with `pdf`. |
| `license` | Yes | License ID from `reference.licenses` (for example `"CC-BY-4.0"`). |
| `related` | No | List of prior or related appearances: `{ scheme, value, attested_relation }`. `scheme` is `"doi"` or `"url"`. `attested_relation` is optional: `"isPreprintOf"`, `"isVersionOf"`, or `"isIdenticalTo"`. |
| `fields.primary` | Yes | Primary field slug from `reference.domains[].fields`. |
| `fields.secondary` | No | Up to 10 secondary field slugs. |
| `fields.topics` | No | Up to 10 topic slugs from `reference.topics`. |
| `keywords` | No | List of short keyword strings. |
| `authors` | Yes | Ordered byline. Each entry is a person or an organization. |
| `ai` | Yes | Either `{ none = true }` or `{ contributors = [...] }`. |
| `ancillary` | Yes | Either `{ answer = "no" }` or `{ answer = "yes", items = [...] }`. |
| `version_notes` | No | Summary of changes for a new version of an existing work on Hub. `valency submit --version-note TEXT` replaces it for one run without changing the file. |
| `title` | No | Overrides the title Hub extracts from the paper. Omit unless needed. |
| `abstract` | No | Overrides the abstract Hub extracts from the paper. Omit unless needed. |
| `review_choice` | No | The Valency review and DOI that `valency submit` asks Hub for before it finalizes each upload from this folder: `"review_and_doi"`, `"review_only"`, or `"neither"`. A review uses Hub's weekly allowance of Valency reviews. You confirm the DOI when you publish on Hub. `valency submit --review-choice CHOICE` replaces it for one run without changing the file. Without it, `valency submit` at a terminal asks once and writes the answer here; elsewhere it leaves the upload's choice on Hub as it is. Needs valency v0.2.0 or later; see [Compatibility](#compatibility). |
| `stale_pdf` | No | What `valency submit` does when the PDF it would send is older than a `.tex` file in the folder: `"ask"` (the default), `"allow"`, `"use_latex"`, or `"stop"`. See [A PDF older than its source](#a-pdf-older-than-its-source). Needs valency v0.3.0 or later; see [Compatibility](#compatibility). |
| `attested` | Yes | Must be `true`. Records your confirmation: "I am an author of this work or am authorized to submit it on behalf of an organization on its byline." |
| `hub` | Managed | Written by `valency submit`. Stores `submission` and `work` UUIDs. |

### Compatibility

`schema_version` stays `1`. This valency reads a `valency.toml` written by v0.1.0, which has no `review_choice`, and sends no review choice for it. valency v0.1.0 refuses a file that has `review_choice` with `valency_toml_invalid`, so update valency, and the version a CI job pins, before you add it.

`stale_pdf` needs valency v0.3.0 or later. v0.1.0 and v0.2.0 refuse a file that has it with `valency_toml_invalid`. To set it without changing `valency.toml`, use your config file or `--stale-pdf` instead.

### `authors` entries

Each item in `[[authors]]` (or `authors` in JSON) is either a person or an organization:

- **Person:**
  - `given_names` (required)
  - `family_name` (optional)
  - `appears_as` (optional). Defaults to `"given_names family_name"`.
  - `email` (required for every co-author)
  - `orcid` (optional)
  - `me` (optional boolean). Set `true` on the one entry representing you, or omit on all entries if you submit for an organization on the byline.
  - `affiliations` (optional list of `{ name, country }`). `name` is required.
- **Organization:**
  - `{ organization = "<org_id>" }` using a Hub organization ID you belong to, with no other keys.

### `ai` contributors

When AI tools contributed to the work, set `ai.contributors` to a list of tool objects:

```json
{
  "ai": {
    "contributors": [
      {
        "template_id": "4f6a8c0e-2b4d-4f6a-8c0e-2b4d6f8a0c2e",
        "component_ids": ["9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d"],
        "credit_roles": ["Software"],
        "attribution_level": "COLLABORATOR"
      }
    ]
  }
}
```

- `template_id` (required): ID from `reference.machine_templates`.
- `component_ids` (optional): IDs from that template's `components`.
- `credit_roles` (required): at least one role key from `reference.credit_roles`.
- `attribution_level` (optional): `"COLLABORATOR"` (default) or `"AUTHOR"`.
- `display_name` (conditional): required when the chosen template sets `requires_display_name = true`.

### `ancillary` items

When code, data, or formal proofs accompany the paper, set `answer = "yes"` and provide `items`:

- `role` (required): `"code"`, `"data"`, `"formal_proof"`, `"formal_proof_registry"`, `"proof_link"`, or `"astra"`.
- `url` or `sha256`: provide a public `url`, or a `sha256` hash if the artifact is not public yet.
- `proof_system` (for `formal_proof`): `"lean4"` (default) or `"bend2"`.

### The `[hub]` table

`valency submit` manages the `[hub]` table in `valency.toml`:

- When a submission starts, `valency submit` writes `submission = "<uuid>"` so interrupted runs resume where they stopped.
- When a submission finalizes, `valency submit` records `work = "<uuid>"` so future runs submit new versions of the same paper.
- Delete `[hub]` only if you intend to submit the folder as an unrelated new paper.

### Git

`valency.toml` holds the emails of everyone on the byline. When `valency` writes it in a Git repository, it adds `valency.toml` to that folder's `.gitignore`, unless a rule already covers it. It does the same for `.valency-answers.json`, where `init` saves answers that Hub refused.

To commit `valency.toml` anyway, for example in a private repository for [CI](ci-and-agents.md#submit-from-github-actions), run `git add -f valency.toml`. Once Git tracks the file, `valency` leaves `.gitignore` as it is.

## Archive packing rules

`valency submit` packs the paper folder into a deterministic `tar.gz` archive before uploading. The archive hash depends only on relative file paths and file bytes, so an unchanged folder always produces the same SHA-256.

### Excluded files

`valency` leaves these out of the archive automatically:

- Hidden files and directories (such as `.git/` and `.env`).
- Anything matched by `.gitignore` or `.hubignore` in the folder, even if the folder is not a Git repository.
- Symlinks and files inside symlinked directories.
- `valency.toml`.

Use `.hubignore` (with `.gitignore` syntax) to exclude build artifacts, drafts, notes, or large data files that Hub does not need. Run `valency submit --dry-run` to inspect the exact file list before uploading.

### Size and file-count limits

- Maximum single file size: **100 MiB**.
- Maximum compressed archive size: **50 MiB**.
- Maximum entry count: **1,000 files or folders** (`too_many_files`).

Exceeding any of these limits stops `valency submit` and `valency submit --dry-run` with an error before any upload starts.

## Main-file selection

When neither `pdf` nor `tex` is set, Hub selects the paper automatically:

1. If any `.tex` file contains both `\documentclass` and `\begin{document}` in its first 64 KiB, Hub reads the project as LaTeX and picks the shortest path when several match.
2. Otherwise, if there are no `.tex` files and there is a single PDF at the top level of the folder, Hub reads that PDF.

### A PDF beside the LaTeX source

Prefer submitting PDFs over LaTeX files where possible. When a PDF in the folder could be the paper that the LaTeX main file makes, valency offers the PDF first, and you confirm it or choose another file. For the LaTeX main file Hub would read, `d/X.tex`, the PDFs offered are:

1. One named after it: `d/X.pdf`, or `X.pdf` in a `build/` or `out/` folder beside `X.tex` or at the top of the paper folder, whichever is found first.
2. Every other PDF at the top of the paper folder, by name. A preprint laid out as `paper.pdf` with its source in `build/main.tex` offers `paper.pdf`.

A PDF counts even when `.gitignore` or `.hubignore` lists it. Hidden PDFs and PDFs in other folders never count. Neither does a PDF that the LaTeX source names, as a figure or an inserted page: any brace argument in a `.tex` file that `submit` would send, such as `\includegraphics{plot}`, `\includepdf{appendix.pdf}`, `\plotone{f1.pdf}` or a macro of your own, with or without `.pdf`, and with comma-separated names split. Arguments of commands that name no file, such as `\documentclass`, `\begin`, `\label`, `\cite` or `\bibliography`, don't count, and the PDF named after the main file is never left out this way. Names resolve from the main file's folder and each `\graphicspath` folder. They match the file name with its own spelling. A name that is plainly a file (an argument of `\includegraphics`, `\includepdf` and similar commands, or one with `.pdf` or a folder in it) also matches in any case when no offered PDF has its spelling. Commented-out lines don't count. valency reads the first 16 MiB of each `.tex` file for this, and doesn't follow macros that build file names.

With neither `pdf` nor `tex` set and a PDF offered:

- `valency init` asks which file is the paper. The PDFs come first, then the LaTeX main file, then "Another file…", which takes a path inside the folder, checked as `--pdf` or `--tex` would check it. A PDF is selected: the only one offered, or the first. It writes your answer as `pdf` or `tex`. When you choose an offered PDF, it still drafts the author list from the LaTeX main file.
- `valency submit` at a terminal asks the same question and writes your answer to `valency.toml`.
- `valency submit` with `--yes`, with `--json`, or with no terminal stops before it sends anything, with `paper_choice_needed`. The error lists every candidate; a single offered PDF has `"recommended": true`. Set `pdf` or `tex` in `valency.toml`, or pass `--pdf` or `--tex`.

A folder with several PDFs and no `.tex` file gets the same question, with only the PDFs, and an unattended run stops the same way. A folder with no `.tex` file and one PDF sends that PDF, as before, and a LaTeX folder with no PDF to offer is sent as before.

### A PDF older than its source

When the PDF that `valency submit` would send is older than a `.tex` file in the folder, the PDF may not match the source. This check applies to a PDF set with `pdf` in `valency.toml` or chosen at the question above, in a folder with a LaTeX main file. `--pdf FILE` on the command line confirms the PDF for that run, so it skips the check. A PDF less than 5 seconds older than the newest `.tex` file is not called stale: a fresh `git clone` or checkout writes every file within a few seconds, in no set order.

The `stale_pdf` setting decides what happens:

| Value | What `valency submit` does |
| --- | --- |
| `ask` (default) | At a terminal, names the newer `.tex` file and asks: send the PDF anyway (selected), send the LaTeX source, or stop to rebuild. With no terminal, stops, as `stop` does. |
| `use_latex` | Sends the folder as LaTeX, and says that it skipped the PDF and why. `pdf` stays in `valency.toml`. |
| `stop` | Stops before it sends anything, with `pdf_stale`. Rebuild the PDF, or choose with `--pdf` or `--tex`. |
| `allow` | Sends the PDF anyway, and says it is older than its source. |

Each place overrides the ones before it:

1. `stale_pdf` in your config file, `config.toml` in the same folder as your author book: `~/.config/valency/config.toml`, or `%APPDATA%\valency\config.toml` on Windows. For example, `stale_pdf = "allow"`. A value valency doesn't know stops `valency submit` with `config_invalid`.
2. `stale_pdf` in `valency.toml`.
3. `--stale-pdf <ask|allow|use_latex|stop>` on `valency submit`, for that run.

`valency submit --dry-run` says which file it would send and why: the file you chose, the PDFs it would offer (`paper.proposed`), and a stale PDF with what the setting will do (`paper.stale`).

### Choosing the file

To choose the file explicitly, set `pdf` or `tex` in `valency.toml` or pass `--pdf FILE` or `--tex FILE` on the command line (flags override `valency.toml` for that run):

- `--pdf FILE` sends only that PDF file. It may point to a PDF ignored by `.gitignore` or `.hubignore` (such as `build/main.pdf`).
- `--tex FILE` sends the full folder archive and tells Hub to parse `FILE` as the LaTeX main file. `FILE` must be included in the archive (not ignored).

`FILE` must be a regular file inside `DIR`, not hidden, not a symlink, and not inside a symlinked folder. Switching between `--pdf` and the full folder changes the archive hash, so `valency submit` asks to send a new version.
