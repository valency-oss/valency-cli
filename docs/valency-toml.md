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
| `review_choice` | No | The Valency review and DOI that `valency submit` asks Hub for before it finalizes each upload from this folder: `"review_and_doi"`, `"review_only"`, or `"neither"`. A review uses Hub's weekly allowance of Valency reviews. You confirm the DOI when you publish on Hub. `valency submit --review-choice CHOICE` replaces it for one run without changing the file. Without it, `valency submit` at a terminal asks once and writes the answer here; elsewhere it leaves the upload's choice on Hub as it is. Needs a valency release after v0.1.0; see [Compatibility](#compatibility). |
| `attested` | Yes | Must be `true`. Records your confirmation: "I am an author of this work or am authorized to submit it on behalf of an organization on its byline." |
| `hub` | Managed | Written by `valency submit`. Stores `submission` and `work` UUIDs. |

### Compatibility

`schema_version` stays `1`. This valency reads a `valency.toml` written by v0.1.0, which has no `review_choice`, and sends no review choice for it. valency v0.1.0 refuses a file that has `review_choice` with `valency_toml_invalid`, so update valency, and the version a CI job pins, before you add it.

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

To choose the file explicitly, set `pdf` or `tex` in `valency.toml` or pass `--pdf FILE` or `--tex FILE` on the command line (flags override `valency.toml` for that run):

- `--pdf FILE` sends only that PDF file. It may point to a PDF ignored by `.gitignore` or `.hubignore` (such as `build/main.pdf`).
- `--tex FILE` sends the full folder archive and tells Hub to parse `FILE` as the LaTeX main file. `FILE` must be included in the archive (not ignored).

`FILE` must be a regular file inside `DIR`, not hidden, not a symlink, and not inside a symlinked folder. Switching between `--pdf` and the full folder changes the archive hash, so `valency submit` asks to send a new version.
