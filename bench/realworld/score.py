"""Score jsglean against the RealWorld front ends build.sh built.

truth.json was written from each front end's own source before any tool ran
on its build. For each app this runs the jsglean command over all of the
app's client scripts at once and counts the API routes it found by path and
by method and path, beside what reading literal paths alone finds - the
rule of internal/literal, written again here so that the baseline is not
what jsglean chose to report - and what it reported that is no route of
the API (noise).

    python3 -I bench/realworld/score.py [path to a jsglean binary]
"""

import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))


def client_scripts(app):
    root = os.path.join(HERE, "work", "dist", app)
    out = []
    for d, _, files in os.walk(root):
        if "/server" in d[len(root):]:
            continue  # what runs on the server is no client's
        out += [os.path.join(d, f) for f in files if f.endswith(".js")]
    return sorted(out)


def norm(p):
    """A route as the truth writes it: relative to the API root, {x} for a value."""
    p = re.sub(r"^https?://[^/]+", "", p).split("?")[0].rstrip("/")
    p = re.sub(r"^\.?/", "", p)
    if "api/" in p:
        p = p.split("api/", 1)[1]
    return re.sub(r"\{[^}]*\}", "{x}", p)


# What a search for paths finds: a quoted string that starts with a slash.
LITERAL = re.compile(r"""["'`](/[A-Za-z0-9_\-.~%/{}:$@!*+,;=?&#]{1,200})["'`]""")


def literal_paths(files):
    got = set()
    for f in files:
        with open(f, encoding="utf-8", errors="replace") as src:
            for m in LITERAL.finditer(src.read()):
                p = re.sub(r"\$\{[^}]*\}", "{x}", m.group(1))
                if re.search(r"[A-Za-z]{2}", p.replace("{x}", "")):
                    got.add(norm(p))
    return got


def main():
    binary = sys.argv[1] if len(sys.argv) > 1 else None
    if binary is None:
        subprocess.run(["cargo", "build", "--release", "--locked"], cwd=ROOT, check=True)
        binary = os.path.join(ROOT, "target", "release", "jsglean")
    truth = json.load(open(os.path.join(HERE, "truth.json")))
    api = truth["conduit"]
    api_paths = {r.split(" ", 1)[1] for r in api}
    total = {"literal": 0, "path": 0, "method": 0, "want": 0, "want_method": 0, "noise": 0}
    for app, info in truth["apps"].items():
        files = client_scripts(app)
        if not files:
            print(f"\n== {app}: not built (run bench/realworld/build.sh)")
            continue
        args = [binary, "-silent", "-built", "-jsonl"]
        for f in files:
            args += ["-f", f]
        out = subprocess.run(args, capture_output=True, text=True, check=True).stdout
        records = [json.loads(line) for line in out.splitlines() if line]
        built = [(r.get("method", ""), r["url"]) for r in records if r["kind"] == "built"]
        literal = literal_paths(files)
        # all of the API, what the client calls of it where server code calls
        # the rest, or none of it
        want = api if info["api"] == "conduit" else info["api"] if isinstance(info["api"], list) else []
        want_paths = {w.split(" ", 1)[1] for w in want}
        own = set(info.get("own", []))  # the app's own server: neither wanted nor noise
        got_paths = {norm(p) for _, p in built}
        got_methods = {f"{m} {norm(p)}" for m, p in built if m}
        hit_paths, hit_methods = got_paths & want_paths, set(want) & got_methods
        noise = sorted({p for _, p in built if norm(p) not in api_paths | own})
        print(f"\n== {app}  [{info['bundler']}]  {len(files)} scripts")
        print(
            f"   literal paths: {len(literal & want_paths)}/{len(want_paths)}"
            f" | built: {len(hit_paths)}/{len(want_paths)} paths,"
            f" {len(hit_methods)}/{len(want)} with method | noise {len(noise)}"
        )
        if noise:
            print("   noise:", noise[:12])
        found_own = sorted({p for _, p in built if norm(p) in own})
        if found_own:
            print("   own server:", found_own)
        missed = sorted(want_paths - got_paths)
        if missed:
            print("   missed:", missed)
        missed_methods = sorted(set(want) - got_methods)
        if missed_methods:
            print("   missed with method:", missed_methods)
        for k, v in (
            ("literal", len(literal & want_paths)),
            ("path", len(hit_paths)),
            ("method", len(hit_methods)),
            ("want", len(want_paths)),
            ("want_method", len(want)),
            ("noise", len(noise)),
        ):
            total[k] += v
    print("\nTOTAL", total)


if __name__ == "__main__":
    main()
