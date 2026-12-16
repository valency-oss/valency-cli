"""Validate local HTTP exchanges against the vendored CLI contract."""

import json
import re
from copy import deepcopy
from pathlib import Path
from urllib.parse import parse_qs, unquote

from jsonschema import Draft202012Validator, FormatChecker
from referencing import Registry

_DOCUMENT = json.loads(
    (Path(__file__).resolve().parents[2] / "contract/cli_v1.openapi.json").read_bytes()
)
_PATHS = _DOCUMENT["paths"]
_FORMATS = FormatChecker()


def example(name: str) -> dict:
    return deepcopy(_DOCUMENT["components"]["schemas"][name]["examples"][0])


def _validate(schema, value):
    # Keep fragment references rooted at the document and disable remote retrieval.
    root = {"components": _DOCUMENT["components"], "allOf": [schema]}
    Draft202012Validator(root, registry=Registry(), format_checker=_FORMATS).validate(
        value
    )


def _operation(method, template):
    try:
        return _PATHS[template][method.lower()]
    except KeyError:
        raise ValueError(f"Unknown operation {method} {template}") from None


def _match(path):
    for template in _PATHS:
        pattern = re.sub(r"{(\w+)}", r"(?P<\1>[^/]+)", template)
        if match := re.fullmatch(pattern, path):
            return template, {k: unquote(v) for k, v in match.groupdict().items()}
    raise ValueError(f"Unknown path {path}")


def route(method, path, headers, raw: bytes):
    pathname, _, search = path.partition("?")
    template, params = _match(pathname)
    operation = _operation(method, template)
    query = parse_qs(search, keep_blank_values=True, strict_parsing=True)
    for parameter in operation.get("parameters", []):
        name = parameter["name"]
        location = parameter["in"]
        if location == "path":
            values = [params[name]]
        elif location == "query":
            values = query.pop(name, [])
        else:
            values = headers.get_all(name, [])
        if not values and not parameter["required"]:
            continue
        if len(values) != 1:
            raise ValueError(f"Expected one {location} parameter {name}")
        _validate(parameter["schema"], values[0])
        if location == "query":
            params[name] = values[0]
    if query:
        raise ValueError(f"Unexpected query parameters {list(query)}")

    body = None
    if "requestBody" in operation:
        if headers.get_content_type() != "application/json":
            raise ValueError("Expected application/json")
        body = json.loads(raw.decode("utf-8"))
        _validate(
            operation["requestBody"]["content"]["application/json"]["schema"], body
        )
    elif raw:
        raise ValueError(f"Unexpected body for {method} {template}")
    return template, params, body


def validate_reply(method, template, status, body):
    responses = _operation(method, template)["responses"]
    if str(status) not in responses:
        raise ValueError(f"Unexpected status {status} for {method} {template}")
    response = responses[str(status)]
    if "content" in response:
        _validate(response["content"]["application/json"]["schema"], body)
    elif body is not None:
        raise ValueError(f"Unexpected body for status {status}")
