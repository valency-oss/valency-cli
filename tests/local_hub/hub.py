# /// script
# requires-python = ">=3.11"
# dependencies = ["jsonschema[format]==4.25.1"]
# ///
import argparse
import hashlib
import json
import sys
from copy import deepcopy
from email import policy
from email.parser import BytesParser
from http.server import BaseHTTPRequestHandler, HTTPServer

from jsonschema import ValidationError

from contract import route, validate_reply
from scenario import Scenario


class Hub(HTTPServer):
    def __init__(self, hold):
        super().__init__(("127.0.0.1", 0), Handler)
        self.origin = f"http://127.0.0.1:{self.server_port}"
        self.scenario = Scenario(self.origin, hold)
        self.calls = 0
        self.violations = 0
        self.file = None
        self.fields = {}

    def handle_error(self, request, client_address):
        self.violations += 1
        super().handle_error(request, client_address)

    def dispatch(self, method, path, headers, raw):
        self.calls += 1
        if method == "POST" and path == "/release":
            self.scenario.hold = False
            return 204, None
        if method == "POST" and path == "/bucket":
            if "Authorization" in headers or self.file is None:
                raise ValueError("unexpected credentials or upload")
            archive = unpack(headers, raw, self.fields)
            if (
                len(archive) != self.file["size"]
                or hashlib.sha256(archive).hexdigest() != self.file["sha256"]
            ):
                raise ValueError("archive differs from submission")
            self.scenario.upload()
            return 204, None

        template, params, body = route(method, path, headers, raw)
        state = deepcopy(self.scenario)
        if headers.get("Authorization") != "Bearer tok_fixture":
            status = 401
            reply = {
                "error": {"code": "cli_token_invalid", "message": "Invalid token."}
            }
        else:
            status, reply = state.handle(method, template, params, headers, body)
        validate_reply(method, template, status, reply)
        if status == 201 and template == "/api/cli/v1/submissions":
            self.file = body["file"]
            self.fields = reply["upload"]["fields"]
        self.scenario = state
        return status, reply


def unpack(headers, raw, fields):
    prefix = f"Content-Type: {headers['Content-Type']}\r\n\r\n".encode()
    form = BytesParser(policy=policy.default).parsebytes(prefix + raw)
    if form.get_content_type() != "multipart/form-data":
        raise ValueError("expected a multipart upload")
    parts = {}
    for part in form.iter_parts():
        name = part.get_param("name", header="content-disposition")
        if name in parts:
            raise ValueError("duplicate upload field")
        parts[name] = part.get_payload(decode=True)
    archive = parts.pop("file", None)
    if archive is None or parts != {k: v.encode() for k, v in fields.items()}:
        raise ValueError("expected the issued upload fields and one file")
    return archive


class Handler(BaseHTTPRequestHandler):
    timeout = 10

    def send_error(self, code, message=None, explain=None):
        self.server.violations += 1
        super().send_error(code, message, explain)

    def handle_request(self):
        try:
            if "Transfer-Encoding" in self.headers:
                raise ValueError("expected a fixed-length request")
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 <= length <= 32 * 1024 * 1024:
                raise ValueError("use a small fixture paper")
            status, reply = self.server.dispatch(
                self.command, self.path, self.headers, self.rfile.read(length)
            )
        except (ValueError, ValidationError) as error:
            print(str(error), file=sys.stderr)
            self.send_error(500, "Fixture or contract mismatch")
            return

        data = b"" if reply is None else json.dumps(reply).encode()
        self.send_response(status)
        if data:
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = handle_request


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="Run one offline Hub scenario.")
    parser.add_argument(
        "--hold", action="store_true", help="Hold reviews until POST /release"
    )
    parser.add_argument("--smoke", metavar="CLI", help="Exercise this binary and exit")
    args = parser.parse_args()
    with Hub(args.hold or bool(args.smoke)) as hub:
        if args.smoke:
            from smoke import exercise

            exercise(hub, args.smoke)
        else:
            print(hub.origin, flush=True)
            try:
                hub.serve_forever()
            except KeyboardInterrupt:
                pass
        print(f"{hub.calls} requests, {hub.violations} violations", file=sys.stderr)
        sys.exit(int(bool(hub.violations)))
