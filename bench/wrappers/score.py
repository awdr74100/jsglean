"""Score jsglean against the front ends build.sh built.

truth.json was written from each front end's own source before any tool ran
on its build. Each front end calls its API through a client of its own - an
object literal, a class instance, a service class - and the truth lists every
request made through it, with the base the client adds, as a path on the
page's own origin or as an absolute URL. A request whose base is only known
at run time is listed under unknown_base by the part the code does know: it
is expected to be left out. Requests the app makes some other way, and code
that is built but never called, are listed under other: they are neither
expected nor noise.

For each app this runs jsglean over all of the app's client scripts at once,
with -base set to the page the app is served from, and counts

  method  truth routes printed with the right method and path
  path    truth routes whose path was printed, with any method or none
  wrong   printed routes that are a truth route without (all of) its base,
          a truth route on a wrong base, or an unknown-base route printed
          with a base made up for it
  noise   anything else printed that is in neither list

and, of what it printed as partial ({base} and the rest: a route whose base
the code reads only at run time), the unknown_base routes it gives with
the right method, the rest of each matching the part the truth writes;
a partial route is never a made-up base, so it is never wrong.

    python3 -I bench/wrappers/score.py [path to a jsglean binary]
"""

import json
import os
import posixpath
import re
import subprocess
import sys
from urllib.parse import urlsplit

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
ORIGIN = "http://bench.invalid"


def client_scripts(app):
    root = os.path.join(HERE, "work", "dist", app)
    out = []
    for d, _, files in os.walk(root):
        rel = d[len(root):]
        if "/server" in rel or "/cache" in rel:
            continue  # what runs on the server, or a build cache, is no client's
        out += [os.path.join(d, f) for f in files if f.endswith(".js")]
    return sorted(out)


def norm(url):
    """A URL as the truth writes it: a path on the page's origin, or the URL
    whole on another; no query; dot segments resolved as a browser does; no
    trailing slash; {x} for a part that varies."""
    url = re.sub(r"\{[^}]*\}", "{x}", url)
    parts = urlsplit(url)
    path = parts.path or "/"
    if path.startswith("/"):
        path = posixpath.normpath(path)
        if path.startswith("//"):
            path = "/" + path.lstrip("/")
    path = path.rstrip("/") or "/"
    host = f"{parts.scheme}://{parts.netloc}" if parts.netloc else ""
    if host == ORIGIN:
        host = ""
    return host + path


def segments(url):
    p = urlsplit(url).path if "://" in url else url
    return [s for s in p.split("/") if s]


def seg_match(got, want):
    """A printed segment matches a truth segment equal to it, a value where
    the truth has {x} (one instance of a route that varies), or {x} where the
    truth has a segment only part of which varies ({x}.json)."""
    return got == want or (want == "{x}" and got != "") or (got == "{x}" and "{x}" in want)


def same(got, want):
    g, w = urlsplit(got), urlsplit(want)
    if (g.scheme, g.netloc) != (w.scheme, w.netloc):
        return False
    gs, ws = segments(got), segments(want)
    return len(gs) == len(ws) and all(seg_match(a, b) for a, b in zip(gs, ws))


def ends_with(got, tail):
    """The last segments of got are tail's; a tail of placeholders alone
    would match anything, and says nothing."""
    gs, ts = segments(got), segments(tail)
    if not any(t != "{x}" for t in ts) or len(ts) > len(gs):
        return False
    return all(seg_match(a, b) for a, b in zip(gs[-len(ts):], ts))


def split(route):
    method, url = route.split(" ", 1)
    return method, norm(url)


def score(binary, app, info):
    files = client_scripts(app)
    if not files:
        return None
    page = info.get("page", "/")
    args = [binary, "-silent", "-built", "-jsonl", "-base", ORIGIN + page]
    for f in files:
        args += ["-f", f]
    out = subprocess.run(args, capture_output=True, text=True, check=True).stdout
    printed, partial = {}, {}
    for line in out.splitlines():
        if line:
            r = json.loads(line)
            if r["kind"] == "built":
                printed.setdefault(norm(r["url"]), set()).add(r.get("method", ""))
            elif r["kind"] == "partial" and r["url"].startswith("{base}"):
                partial.setdefault(norm(r["url"][len("{base}") :]), set()).add(r.get("method", ""))
    want = [(split(r), e) for r, e in info["routes"].items()]
    unknown = [(split(r), e) for r, e in info.get("unknown_base", {}).items()]
    other = [split(r)[1] for r in info.get("other", {})]
    hit_path, hit_method = [], []
    for (m, u), _ in want:
        got = [p for p in printed if same(p, u)]
        if got:
            hit_path.append(f"{m} {u}")
            if any(m in printed[p] for p in got):
                hit_method.append(f"{m} {u}")
    wrong, noise = [], []
    for p, methods in sorted(printed.items()):
        label = f"{'|'.join(sorted(x for x in methods if x)) or '-'} {p}"
        if any(same(p, u) for (_, u), _ in want) or any(same(p, u) for u in other):
            continue
        # the route without its base, or on another: a truth route's path ends
        # with what was printed, or what was printed ends with the part the
        # client's caller wrote
        if any(ends_with(u, p) or ends_with(p, e.get("tail", "")) for (_, u), e in want):
            wrong.append(label)
        elif any(ends_with(p, u) for (_, u), _ in unknown):
            wrong.append(label)
        else:
            noise.append(label)
    unknown_printed = [f"{m} {u}" for (m, u), _ in unknown if any(ends_with(p, u) for p in printed)]
    unknown_partial = [f"{m} {u}" for (m, u), _ in unknown if any(same(p, u) and m in ms for p, ms in partial.items())]
    return {
        "files": len(files),
        "want": len(want),
        "path": hit_path,
        "method": hit_method,
        "missed": [f"{m} {u}" for (m, u), _ in want if f"{m} {u}" not in hit_method],
        "unknown": len(unknown),
        "unknown_printed": unknown_printed,
        "unknown_partial": unknown_partial,
        "partial": len(partial),
        "wrong": wrong,
        "noise": noise,
    }


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else None
    if binary is None:
        subprocess.run(["cargo", "build", "--release", "--locked"], cwd=ROOT, check=True)
        binary = os.path.join(ROOT, "target", "release", "jsglean")
    truth = json.load(open(os.path.join(HERE, "truth.json")))
    total = {
        "method": 0,
        "path": 0,
        "want": 0,
        "wrong": 0,
        "unknown": 0,
        "unknown_printed": 0,
        "unknown_partial": 0,
        "noise": 0,
    }
    rows = []
    for app, info in truth["apps"].items():
        s = score(binary, app, info)
        if s is None:
            print(f"\n== {app}: not built (run bench/wrappers/build.sh)")
            continue
        print(f"\n== {app}  [{info['framework']}, {info['bundler']}]  {s['files']} scripts")
        print(f"   shape: {info['shape']}")
        print(
            f"   routes: {len(s['method'])}/{s['want']} with method, {len(s['path'])}/{s['want']} paths"
            f" | wrong {len(s['wrong'])}"
            f" | unknown base printed {len(s['unknown_printed'])}/{s['unknown']},"
            f" as partial {len(s['unknown_partial'])}/{s['unknown']} ({s['partial']} partial printed)"
            f" | noise {len(s['noise'])}"
        )
        for k in ("missed", "wrong", "unknown_printed", "noise"):
            if s[k]:
                print(f"   {k}:", ", ".join(s[k]))
        rows.append((app, s))
        total["method"] += len(s["method"])
        total["path"] += len(s["path"])
        total["want"] += s["want"]
        total["wrong"] += len(s["wrong"])
        total["unknown"] += s["unknown"]
        total["unknown_printed"] += len(s["unknown_printed"])
        total["unknown_partial"] += len(s["unknown_partial"])
        total["noise"] += len(s["noise"])
    print("\n| app | method | path | wrong | unknown base printed | unknown base as partial | noise |")
    print("| --- | --- | --- | --- | --- | --- | --- |")
    for app, s in rows:
        print(
            f"| {app} | {len(s['method'])}/{s['want']} | {len(s['path'])}/{s['want']}"
            f" | {len(s['wrong'])} | {len(s['unknown_printed'])}/{s['unknown']}"
            f" | {len(s['unknown_partial'])}/{s['unknown']} | {len(s['noise'])} |"
        )
    print(
        f"| TOTAL | {total['method']}/{total['want']} | {total['path']}/{total['want']}"
        f" | {total['wrong']} | {total['unknown_printed']}/{total['unknown']}"
        f" | {total['unknown_partial']}/{total['unknown']} | {total['noise']} |"
    )


if __name__ == "__main__":
    main()
