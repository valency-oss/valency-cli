from copy import deepcopy
from datetime import UTC, datetime, timedelta
from secrets import token_hex, token_urlsafe

from contract import example


def require(condition, message):
    if not condition:
        raise ValueError(message)


class Scenario:
    def __init__(self, origin: str, hold: bool):
        self.origin = origin
        self.hold = hold
        self.phase = "new"
        self.metadata = example("MetadataReadV1")
        self.submission = example("SubmissionStatusV1")
        self.work = example("WorkV1")
        self.snapshot = example("ReviewSnapshotV1")
        self.metadata["metadata"].update(
            title="Sparse Kernel Estimation of Ocean Heat Uptake",
            abstract="We bound prediction error for a sparse kernel estimator of ocean heat uptake.",
        )
        self.finding = self.snapshot["items"][0]["findings"][0]
        self.finding["responses"] = []
        self.posts = {}
        self.responses = {}

        submission_id = self.submission["id"]
        work_id = self.work["id"]
        self.submission["submission_url"] = f"{origin}/submit/continue/{submission_id}"
        self.snapshot["review_url"] = f"{origin}/works/{work_id}/manage"
        self.ids = {
            "submission_id": submission_id,
            "work_id": work_id,
            "work_key": work_id,
            "work_version_id": self.snapshot["target"]["work_version_id"],
            "request_id": self.snapshot["request"]["id"],
            "review_id": self.snapshot["review_ids"][0],
        }

    def upload(self):
        require(self.phase == "created", "expected one upload after creation")
        self.phase = "uploaded"

    def handle(self, method, template, params, headers, body):
        for name, expected in self.ids.items():
            if name in params:
                require(params[name] == expected, f"unknown {name}")

        route = template.removeprefix("/api/cli/v1/")
        if method == "GET" and route == "whoami":
            return 200, dict(example("WhoAmIV1"), hub_origin=self.origin)
        if method == "GET" and route == "reference":
            return 200, example("ReferenceV1")
        if method == "POST" and route == "check":
            require(body.get("target") is None, "expected a new paper")
            return 204, None
        if method == "POST" and route == "submissions":
            require(
                self.phase == "new" and body.get("target") is None,
                "expected one new paper",
            )
            created = example("CreatedV1")
            created["upload"]["url"] = f"{self.origin}/bucket"
            created["upload"]["expires_at"] = (
                datetime.now(UTC) + timedelta(minutes=15)
            ).isoformat()
            self.work["raw_sha256"] = body["file"]["sha256"]
            self.phase = "created"
            return 201, created

        if self.phase != "finalized":
            return self._submit(method, route, headers, body)
        if method == "GET" and route == "submissions/{submission_id}":
            return 200, self.submission.copy()
        if method == "GET" and route == "works/{work_id}":
            return 200, self.work.copy()
        if method == "GET" and route.endswith("/reviews"):
            return 200, self._reviews(params.get("view", "full"))

        require(not self.hold, "review still running")
        require("work_version_id" in params, "write to the finalized version")
        if method == "PUT" and route.endswith("/review-responses-done"):
            expected = self.snapshot["review_ids"] if body["done"] else []
            require(body["review_ids"] == expected, "unexpected acknowledged reviews")
            mark = example("ReviewResponsesDoneV1") if body["done"] else None
            self.snapshot.update(
                responses_done=mark, responses_pending=not body["done"]
            )
            return 200, {"responses_done": mark}
        if method == "POST" and route.endswith("/responses"):
            return self._post(body)
        if method in ("PATCH", "DELETE") and "response_id" in params:
            return self._change(method, params["response_id"], headers, body)
        raise ValueError(f"unsupported {method} {route}")

    def _submit(self, method, route, headers, body):
        if (
            self.phase == "created"
            and method == "GET"
            and route == "submissions/{submission_id}"
        ):
            return 200, dict(
                self.submission, status="awaiting_upload", document=None, work_id=None
            )
        require(
            self.phase in ("uploaded", "patched", "chosen"), "upload the paper first"
        )
        base = "submissions/{submission_id}"
        if method == "GET" and route == base:
            return 200, dict(
                self.submission, status="ready_to_finalize", document=None, work_id=None
            )
        if method == "GET" and route == base + "/metadata":
            return 200, deepcopy(self.metadata)
        if method == "PATCH" and route == base:
            require(
                headers.get("If-Match") == self.metadata["etag"], "stale metadata etag"
            )
            require(self.phase == "uploaded", "metadata already saved")
            self.metadata.update(metadata=body["metadata"], etag=f'"{token_hex(16)}"')
            self.work["title"] = self.snapshot["title"] = body["metadata"]["title"]
            self.phase = "patched"
            return 204, None
        if method == "PUT" and route == base + "/review-choice":
            require(self.phase == "patched", "save metadata before review choice")
            require(body == {"review": True, "doi": False}, "expected review_only")
            self.phase = "chosen"
            return 200, dict(body, review_request_id=None)
        if method == "POST" and route == base + "/finalize":
            require(self.phase == "chosen", "save the review choice before finalizing")
            self.phase = "finalized"
            return 200, self.submission.copy()
        raise ValueError(f"unsupported {method} {route}")

    def _reviews(self, view):
        snapshot = deepcopy(self.snapshot)
        if self.hold:
            snapshot["request"].update(
                status="running", review_id=None, finished_at=None
            )
            snapshot.update(review_ids=[], items=[], responses_pending=False)
        else:
            snapshot["items"][0]["findings"][0]["responses"] = list(
                self.responses.values()
            )
        if view == "status":
            snapshot["items"] = None
        return snapshot

    def _post(self, body):
        require(body["finding_id"] == self.finding["id"], "unknown finding")
        require(body["body"].strip(), "empty response")
        key = body["response_id"]
        if key in self.posts:
            require(
                self.posts[key] == body, "response id reused with different content"
            )
            require(key in self.responses, "response already deleted")
            return 200, self.responses[key].copy()

        response = example("ReviewResponseV1")
        response.update(id=key, body=body["body"], status=body["status"])
        self.posts[key] = body.copy()
        self.responses[key] = response
        return 201, response.copy()

    def _change(self, method, key, headers, body):
        require(key in self.responses, "unknown response")
        response = self.responses[key]
        require(
            headers.get("If-Match") == f'"{response["revision"]}"',
            "stale response revision",
        )
        if method == "DELETE":
            del self.responses[key]
            return 204, None

        changes = {k: v for k, v in body.items() if v is not None}
        require(changes and changes.get("body", response["body"]).strip(), "empty edit")
        edited = dict(
            response,
            **changes,
            revision=token_urlsafe(32),
            updated_at=datetime.now(UTC).isoformat(),
        )
        self.responses[key] = edited
        return 200, edited.copy()
