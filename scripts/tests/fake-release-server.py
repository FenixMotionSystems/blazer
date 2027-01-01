#!/usr/bin/env python3
"""A tiny release server that looks like GitHub, for the installer tests.

It serves four things out of one folder, on 127.0.0.1 and a port the kernel
picks:

    GET /repos/<owner>/<name>/releases              a list with the one release
    GET /repos/<owner>/<name>/releases/latest       the release metadata
    GET /repos/<owner>/<name>/releases/tags/<tag>   the same, addressed by tag
    GET /download/<tag>/<file>                      one asset

The point is that `install.sh` and `install.ps1` can be exercised end to end —
metadata, download, checksum — with no network and no GitHub: the test writes
the files it wants to serve, starts this, and points the installer at it with
BLAZER_API_BASE and BLAZER_RELEASE_BASE.

Standard library only, so the test needs nothing but python3.
"""

import argparse
import json
import os
import signal
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlparse


class Handler(BaseHTTPRequestHandler):
    root = "."
    tag = "v0.9.9"
    token = ""

    def log_message(self, *args):
        # The test prints its own lines; a request log would only add noise.
        pass

    def send_json(self, payload, status=200):
        body = json.dumps(payload).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def send_release(self, as_list=False):
        base = "http://127.0.0.1:%d" % self.server.server_address[1]
        assets = []
        for name in sorted(os.listdir(self.root)):
            path = os.path.join(self.root, name)
            if os.path.isfile(path):
                assets.append(
                    {
                        "name": name,
                        "size": os.path.getsize(path),
                        "browser_download_url": "%s/download/%s/%s" % (base, self.tag, name),
                    }
                )
        release = {
            "tag_name": self.tag,
            "name": "Blazer " + self.tag,
            "html_url": "%s/releases/%s" % (base, self.tag),
            "assets": assets,
        }
        self.send_json([release] if as_list else release)

    def send_asset(self, name):
        path = os.path.join(self.root, os.path.basename(name))
        if not os.path.isfile(path):
            self.send_json({"message": "Not Found"}, status=404)
            return
        with open(path, "rb") as handle:
            data = handle.read()
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def authorized(self):
        if not self.token:
            return True
        return self.headers.get("Authorization") == "Bearer " + self.token

    def do_GET(self):
        if not self.authorized():
            self.send_json({"message": "Not Found"}, status=404)
            return
        path = unquote(urlparse(self.path).path)
        # A tag with a suffix is a beta, and GitHub leaves those out of `latest`.
        if path.endswith("/releases/latest") and "-" in self.tag:
            self.send_json({"message": "Not Found"}, status=404)
        elif path.endswith("/releases/latest"):
            self.send_release()
        elif path.endswith("/releases"):
            self.send_release(as_list=True)
        elif "/releases/tags/" in path:
            asked = path.rsplit("/", 1)[-1]
            if asked == self.tag:
                self.send_release()
            else:
                self.send_json({"message": "Not Found"}, status=404)
        elif path.startswith("/download/"):
            self.send_asset(path.rsplit("/", 1)[-1])
        else:
            self.send_json({"message": "Not Found"}, status=404)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", required=True, help="folder holding the release assets")
    parser.add_argument("--tag", default="v0.9.9", help="tag the metadata advertises")
    parser.add_argument("--port-file", required=True, help="where to write the port it picked")
    parser.add_argument(
        "--require-token",
        default="",
        help="answer 404 unless the request carries this bearer token (a private repository)",
    )
    args = parser.parse_args()

    Handler.root = os.path.abspath(args.root)
    Handler.tag = args.tag
    Handler.token = args.require_token
    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(args.port_file, "w") as handle:
        handle.write(str(server.server_address[1]))

    # Not `server.shutdown()`: it waits for serve_forever to finish, and this
    # runs on top of serve_forever, in the same thread. It never returned, and
    # every test run left its servers behind.
    def stop(*_):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, stop)
    print("fake release server on 127.0.0.1:%d" % server.server_address[1], flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
