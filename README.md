# jsglean

[![CI](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml/badge.svg)](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/awdr74100/jsglean)](https://github.com/awdr74100/jsglean/releases)

Maps the API behind a web app from its front-end JavaScript: method, full path
and parameters of the requests the app can send. For security teams, their
scanners and their AI agents.

```js
// config.js
export const BASE = "/api/v2";

// http.js
import { BASE } from "./config.js";
export const patch = (path, body) =>
  fetch(BASE + path, { method: "PATCH", body: JSON.stringify(body) });

// users.js
import { patch } from "./http.js";
export const rename = (id, name) => patch("/users/" + id, { name });
```

```console
$ jsglean -u https://app.example.com
PATCH https://app.example.com/api/v2/users/{x}
```

- Follows values across modules, wrappers and HTTP clients, in minified bundles too.
- Fetches lazy-loaded chunks, so one URL covers pages you have not opened.
- Never runs scripts and never calls the endpoints it finds.
- Single binary, no browser. Time, memory and request rate can be capped.

## Install

Linux and macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/awdr74100/jsglean/main/scripts/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/awdr74100/jsglean/main/scripts/install.ps1 | iex
```

x64 and ARM64. Run the same line again to update.

| Variable | |
| --- | --- |
| `JSGLEAN_VERSION` | version to install, such as `0.1.0`; default: latest |
| `JSGLEAN_INSTALL_DIR` | default: `~/.local/bin`, or `%LOCALAPPDATA%\Programs\jsglean` on Windows |

Binaries are also on the [releases page](https://github.com/awdr74100/jsglean/releases).
To build from source, with Rust and a C compiler:

```sh
cargo install --locked --git https://github.com/awdr74100/jsglean
```

## Usage

```sh
jsglean -u https://app.example.com                       # a page and all its scripts
jsglean -u https://app.example.com -H 'Cookie: sid=...'  # signed in
jsglean -f dist -base https://app.example.com            # files on disk
cat pages.txt | jsglean -jsonl -o routes.jsonl           # many pages
```

`jsglean -h` lists every flag.

## Works with your tools

**DAST.** Give a scanner the endpoints a crawler does not reach:

```sh
jsglean -u https://app.example.com -jsonl -built |
  jq -r 'select(.method == "GET") | .url | gsub("{x}"; "1")' > urls.txt
```

`-proxy http://127.0.0.1:8080` sends jsglean's own traffic through Burp or ZAP.

**SAST and CI.** Run it on the build next to your code scanner. The output is
stable, so a diff shows the API calls a release adds or drops:

```sh
jsglean -f dist -base https://app.example.com -built -o routes.txt
git diff --exit-code routes.txt
```

**AI agents.** Add this to the prompt or tool list:

```text
jsglean -u URL -jsonl -built -silent -max-time 60s -limit 200
  Lists the API requests a web app's front end can send, one JSON object a line.
  Sends nothing to those endpoints. Add -H 'Cookie: ...' for a signed-in user.
  {x} is a value to fill in. Use -summary for counts, -context for the code.
```

| Team | Use |
| --- | --- |
| Red | attack surface: endpoints, object ids and body fields to test |
| Blue | inventory: what the front end exposes, and undocumented endpoints |
| Purple | one endpoint list to attack and to check detection against |

## Output

```json
{"url":"https://app.example.com/api/v2/users/{x}","method":"PATCH","kind":"built","source":"https://app.example.com/users.js","page":"https://app.example.com/","body":["name"]}
```

| `kind` | |
| --- | --- |
| `built` | the code calls it |
| `partial` | the code calls it, but its base, `{base}`, is only known at run time |
| `literal` | the path appears in a script; no call was found |
| `incomplete` | last line: something was not read, see `reasons` |
| `omitted` | last line: `count` routes were left out by `-limit` |

Exit status: `0` everything was read, `1` something was not, `2` wrong command
line, `130` or `143` interrupted.

## Benchmark

26 open-source front ends, built for production, scored against the requests in
their source:

| | jsglean | [jsluice](https://github.com/BishopFox/jsluice) |
| --- | --- | --- |
| Paths found | **336 / 338** | 46 / 338 |
| With the right method | **406 / 410** | 0 / 410 |
| Wrong or unrelated results | **49** | 434 |

The rules were tuned with these apps at hand, and jsluice does not aim to join
URLs across files. Method, speed and how to reproduce: [bench](bench).

## Limits

- Reads the pages you give it and does not follow links. Pair it with a crawler
  for sites made of many pages.
- Sees only the scripts the site sends you. Many apps need a session cookie.
- Cannot see APIs that only the server calls.

## License

[MIT](LICENSE). Use it only on systems you are authorized to test.
[Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Code of Conduct](CODE_OF_CONDUCT.md)
