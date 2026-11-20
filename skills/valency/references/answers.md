# The answers file

`valency init --answers <file>` reads the researcher's answers as one JSON object. `init` checks
them with Hub and writes them to `valency.toml`. Look up every id and slug in
`valency reference --json`, except an organization's id (see "Authors").

## Example

```json
{
  "schema_version": 1,
  "license": "CC-BY-4.0",
  "related": [
    { "scheme": "doi", "value": "10.1234/example", "attested_relation": "isPreprintOf" }
  ],
  "fields": {
    "primary": "oceanography",
    "secondary": ["climatology"],
    "topics": ["ocean-heat-content"]
  },
  "keywords": ["ocean heat", "argo floats"],
  "authors": [
    {
      "given_names": "Ada",
      "family_name": "Lovelace",
      "email": "ada@example.edu",
      "orcid": "0000-0002-1825-0097",
      "me": true,
      "affiliations": [{ "name": "University of London", "country": "GB" }]
    },
    {
      "given_names": "Charles",
      "family_name": "Babbage",
      "email": "cb@example.org",
      "affiliations": [{ "name": "Analytical Engines Ltd" }]
    }
  ],
  "ai": {
    "contributors": [
      {
        "template_id": "4f6a8c0e-2b4d-4f6a-8c0e-2b4d6f8a0c2e",
        "component_ids": ["9a8b7c6d-5e4f-4a3b-2c1d-0e9f8a7b6c5d"],
        "credit_roles": ["Software"]
      }
    ]
  },
  "ancillary": {
    "answer": "yes",
    "items": [{ "role": "code", "url": "https://github.com/ada/ocean-heat" }]
  },
  "attested": true
}
```

## Keys

| Key | Required | Value |
|---|---|---|
| `schema_version` | yes | `1`. |
| `license` | yes | A license `id` from `licenses`. |
| `related` | no | Where else the paper appears. Each entry has `scheme` (`doi` or `url`), `value`, and optionally `attested_relation`: `isPreprintOf`, `isVersionOf` or `isIdenticalTo`, as the researcher states it. |
| `fields.primary` | yes | A field `slug` from `domains[].fields`. |
| `fields.secondary` | no | More field slugs. |
| `fields.topics` | no | Topic slugs from `topics`, up to 10. |
| `keywords` | no | Short phrases. |
| `authors` | yes | The byline, in order. See "Authors". |
| `ai` | yes | `{ "none": true }`, or `contributors`. See "AI use". |
| `ancillary` | yes | `{ "answer": "no" }`, or `"answer": "yes"` with `items`. See "Code, data and proofs". |
| `version_notes` | no | For a new version: what changed. |
| `title` | no | Only to replace the title Hub reads from the paper. |
| `abstract` | no | Only to replace the abstract Hub reads from the paper. |
| `attested` | yes | `true`, and only after the researcher confirms the attestation. `false` is refused. |

Leave out `hub`. `valency submit` writes that table, and `init` keeps it.

## Authors

Each entry is one person or one organization.

- **A person** has `given_names`, and optionally `family_name`, `appears_as` (the name as printed,
  when it differs from "given family"), `email`, `orcid` and `affiliations` (each with `name` and
  an optional `country`).
- **Every co-author needs an `email`.** An ORCID iD is optional.
- **`"me": true` marks the researcher.** Exactly one person has it, unless the researcher submits
  for an organization on the byline and isn't an author.
- **An organization** is `{ "organization": "<id>" }` and takes no other key. Its id is one of the
  researcher's Hub organizations. No command lists those ids, so ask the researcher for it.

## AI use

`{ "none": true }` when no AI tool contributed. Otherwise give one entry in `contributors` for each
tool:

- `template_id`: an id from `machine_templates`.
- `component_ids`: the ids of that template's components the researcher used, from its
  `components`.
- `credit_roles`: at least one `key` from `credit_roles`, naming what the tool did.
- `attribution_level` (optional): `COLLABORATOR` (the default) or `AUTHOR`.
- `display_name`: required only for a template whose `requires_display_name` is true.

## Code, data and proofs

`{ "answer": "no" }` when nothing goes with the paper. Otherwise `"answer": "yes"` and one or more
`items`, each with a `role` and usually a `url`:

| `role` | What it links to |
|---|---|
| `code` | Source code. |
| `data` | A dataset. |
| `formal_proof` | A formal proof. Add `proof_system`: `lean4` (the default) or `bend2`. |
| `formal_proof_registry` | A proof in a public registry. |
| `proof_link` | Any other link to a proof. |
| `astra` | An ASTRA workflow. |

Give `sha256` instead of a public `url` for an artifact that isn't public yet.
