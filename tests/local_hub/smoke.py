import json
import os
import subprocess
from email.message import Message
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Thread
from uuid import uuid4

from jsonschema import ValidationError

from contract import route, validate_reply


def check_validator():
    headers = Message()
    headers["Content-Type"] = "application/json"
    for function, args in [
        (route, ("POST", "/api/cli/v1/check", headers, b"{}")),
        (validate_reply, ("GET", "/api/cli/v1/whoami", 200, {})),
    ]:
        try:
            function(*args)
        except ValidationError:
            continue
        raise AssertionError(f"{function.__name__} accepted an empty object")


def exercise(hub, binary):
    if not __debug__:
        raise RuntimeError("Smoke checks require Python assertions")
    check_validator()
    Thread(target=hub.serve_forever, daemon=True).start()
    try:
        with TemporaryDirectory() as home:
            run_flow(hub, str(Path(binary).resolve()), Path(home))
    finally:
        hub.shutdown()


def run_flow(hub, binary, home):
    paper = home / "paper"
    paper.mkdir()
    (paper / "paper.pdf").write_bytes(b"%PDF-1.7\nfixture")

    def cli(*args, code=0, token="tok_fixture", answers=None):
        env = {k: v for k, v in os.environ.items() if not k.startswith("VALENCY_")}
        env.update(
            HOME=str(home),
            XDG_CONFIG_HOME=str(home),
            APPDATA=str(home),
            VALENCY_HUB_URL=hub.origin,
            VALENCY_NO_UPDATE_CHECK="1",
            NO_PROXY="127.0.0.1",
            no_proxy="127.0.0.1",
        )
        if token:
            env["VALENCY_TOKEN"] = token
        result = subprocess.run(
            [binary, *args, "--json"],
            cwd=paper,
            check=False,
            env=env,
            capture_output=True,
            input=json.dumps(answers) if answers else "",
            text=True,
            timeout=15,
        )
        assert result.returncode == code, (args, result.stderr, result.stdout)
        data = json.loads(result.stdout)
        assert isinstance(data, dict)
        return data

    init = ["init", "--questions"]
    assert cli(*init, code=1, token=None)["error"]["code"] == "cli_token_missing"
    assert hub.calls == 0
    assert cli(*init, code=1, token="invalid")["error"]["code"] == "cli_token_invalid"
    ref = cli(*init)["reference"]
    cli(
        "init",
        "--answers",
        "-",
        "--yes",
        answers={
            "schema_version": 1,
            "license": ref["licenses"][0]["id"],
            "fields": {"primary": ref["domains"][0]["fields"][0]["slug"]},
            "authors": [
                {
                    "given_names": "Ada",
                    "family_name": "Lovelace",
                    "email": "ada@example.edu",
                    "me": True,
                }
            ],
            "ai": {"none": True},
            "ancillary": {"answer": "no"},
            "attested": True,
            "review_choice": "review_only",
        },
    )
    assert cli("submit", "--dry-run")["status"] == "ready"
    submitted = cli("submit", "--yes", "--wait", "5s")
    assert submitted["status"] == "finalized" and submitted["submission_id"]
    wait = ["reviews", "status", "--wait", "1s"]
    timeout = cli(*wait, code=75)
    assert timeout["stop"]["reason"] == "wait_expired" and timeout["retry"]
    hub.scenario.hold = False
    ready = cli(*wait)
    assert ready["status"] == "ready"
    target = ["--version", ready["target"]["work_version_id"]]
    show = ["reviews", "show", *target]
    review = cli(*show)["items"][0]
    address = [*target, "--review", review["id"]]
    response = str(uuid4())
    post = [
        "reviews",
        "respond",
        *address,
        "--finding",
        review["findings"][0]["id"],
        "--response-id",
        response,
        "--status",
        "will_address",
        "--body",
        "We will clarify.",
    ]
    revision = cli(*post)["response"]["revision"]
    cli(*post)
    replies = cli(*show)["items"][0]["findings"][0]["responses"]
    assert len(replies) == 1 and replies[0]["id"] == response
    assert replies[0]["body"] == "We will clarify."
    assert replies[0]["status"] == "will_address" and replies[0]["revision"] == revision
    change = [*address, "--response", response, "--if-revision"]
    edit = cli(
        "reviews",
        "edit",
        *change,
        revision,
        "--status",
        "addressed",
        "--body",
        "We clarified the assumption.",
    )
    current = edit["response"]["revision"]
    assert current != revision
    (saved,) = cli(*show)["items"][0]["findings"][0]["responses"]
    assert (
        saved["status"] == "addressed"
        and saved["body"] == "We clarified the assumption."
    )
    assert saved["revision"] == current
    done = ["reviews", "done", *target, "--yes"]
    cli(*done, "--seen-review", review["id"])
    assert cli(*show)["responses_done"]["covers_latest"]
    cli(*done, "--undo")
    cli("reviews", "delete", *change, current, "--yes")
    final = cli(*show)
    assert not final["responses_done"] and final["counts"]["needs_response"] == 1
