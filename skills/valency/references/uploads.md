# Upload reviews to a collection

Consult this reference when someone wants to put their own reviews, as OCRS JSON files, into one of
their Hub collections. It has nothing to do with the review Valency writes. Run
`valency reviews upload --help` first for the JSON fields and exit codes.

- **Approval:** Uploading reviews needs approval from Valency. On `review_upload_not_granted`, tell
  the person to email support@valency.io to ask for access, and stop.
- **Who reads them:** the people named on the collection, and nobody else. Confirm the collection
  with the person before the first upload.
- **The files:** never change a review's content to get it accepted. Report each refused file with
  its `error`, and let the person fix it.

```sh
valency reviews upload reviews/ --collection <id_or_url> --json
```

- **Exit 0:** every file is on Hub. `counts.already_uploaded` were there before.
- **Exit 1:** read `files` for each `refused` one, or `error` when the upload didn't start. If
  `retry` is true, Hub couldn't be reached: run the same command again after the wait in `next`.
- **Exit 75:** wait as `next` says, then run the same command again. Hub stores a file once, so
  nothing is added twice. Each run is its own upload.
- Give the person every run's `upload_id` and `remove_command`: that is how they take it back.
