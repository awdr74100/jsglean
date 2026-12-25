#!/usr/bin/env python3
"""Answers to the flags score.py uses, with jsluice's results.

    go install github.com/BishopFox/jsluice/cmd/jsluice@latest
    python3 -I bench/wrappers/score.py bench/jsluice.py

jsluice's EXPR, a part it does not know, is written {x}; one in front is a base
it does not know, as in jsglean's partial routes; bench/realworld, which scores
paths below the API's root, gets such a URL without it and counts it. A relative URL is resolved
against the page. What jsluice marks as a plain string, not a call or an
assignment, is left out, as -built leaves out jsglean's; ALL=1 keeps it.
"""

import json
import os
import subprocess
import sys
from urllib.parse import urljoin

args = sys.argv[1:]
base = args[args.index("-base") + 1] if "-base" in args else ""
files = [args[i + 1] for i, a in enumerate(args) if a == "-f"]
found = subprocess.run(
    [os.environ.get("JSLUICE", "jsluice"), "urls", *files],
    stdout=subprocess.PIPE,
    check=True,
).stdout.decode("utf-8", "replace")
for line in found.split("\n"):
    if not line:
        continue
    r = json.loads(line)
    if r["type"] == "stringLiteral" and not os.environ.get("ALL"):
        continue
    url = r["url"].replace("EXPR", "{x}")
    kind = "built"
    if url.startswith("{x}") and not base:
        url = url[3:]
    elif url.startswith("{x}"):
        url, kind = "{base}" + url[3:], "partial"
    else:
        try:
            url = urljoin(base, url)
        except ValueError:
            continue
    print(json.dumps({"url": url, "method": r.get("method") or "", "kind": kind}))
