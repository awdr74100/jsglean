# jsglean

[![CI](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml/badge.svg)](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml)

**API recon for AI pentest agents and red teams. Give it a target URL, get back
the requests its front end can send: method, whole path and parameters, ready to
test.**

An agent that attacks a web app first needs to know what there is to attack. The
front end's JavaScript knows: every endpoint the interface can call, admin pages
and features the agent has not reached included. But the agent cannot read it
well. Bundles are megabytes of minified code, far more than fits a context
window, and a regular expression over them returns fragments to guess from:

```js
// config.js
export const BASE = "/api/v2";

// http.js
import { BASE } from "./config.js";
const send = (method, path, body) =>
  fetch(BASE + path, { method, body: JSON.stringify(body) });
export const http = {
  get: (path) => send("GET", path),
  patch: (path, body) => send("PATCH", path, body),
};

// users.js
import { http } from "./http.js";
export const load = (id) => http.get(`/users/${id}?expand=roles`);
export const rename = (id, name) => http.patch("/users/" + id, { name });
```

| What a regular expression sees | What jsglean returns |
| --- | --- |
| `/api/v2` | `GET /api/v2/users/{x}`, query `expand` |
| `/users/` | `PATCH /api/v2/users/{x}`, body `name` |
| `/users/${id}?expand=roles` | |

The right side can be tested as it is: an object id to try for broken access
control, a body field to try for mass assignment. jsglean gets there by following
the code through modules, wrappers and HTTP clients, also after a bundler has
renamed everything and split it into hundreds of files.

## Made for an agent's sandbox

- **Few tokens, little guessing.** One line a request instead of megabytes of
  JavaScript. `-summary` first, `-limit` to cap it, `-context` to see the code.
- **It finds what has not loaded yet.** One URL is enough: it also fetches the
  chunks the app would load on other pages.
- **It says what it does not know.** `{x}` varies, `{base}` is only known at run
  time, and a route it is not sure of is left out. A made-up endpoint costs an
  agent requests and steps.
- **It ends.** `-max-time` and `-max-memory` bound it. When something was cut
  short it still prints what it has, and says so.
- **A hostile target cannot turn it on you.** Scripts are never run. They are
  parsed in a separate process, and a public page cannot send it to your
  internal network or to cloud metadata.
- **It is quiet.** GET requests for the page and its scripts, at a limited rate.
  It never calls the endpoints it finds: that is for you to decide.
- **One binary.** No browser, no runtime, no configuration.

On 19 deployed open-source apps, scored against their own API documents, it
found 2469 of 3803 documented routes with the right method. No front end calls
every route its server has, so that is a floor and not a rate of success. Some
rules were improved on these same apps, so expect less on others.

## Install

From source, with [Rust](https://rustup.rs) and a C compiler:

```sh
cargo install --locked --git https://github.com/awdr74100/jsglean
```

## Give it to an agent

```sh
jsglean -u https://app.example.com -jsonl -built -silent -max-time 60s -limit 200
```

```json
{"url":"https://app.example.com/api/v2/users/{x}","method":"PATCH","kind":"built","source":"https://app.example.com/assets/users.js","page":"https://app.example.com/","body":["name"]}
```

- `kind` is how sure it is: `built`, the code calls it; `partial`, the same
  behind a base that is not known; `literal`, a script only mentions the path.
- A result that is not whole says so: exit status 1, and a last line such as
  `{"kind":"incomplete","reasons":["…"]}`. Routes left out by `-limit` are
  counted in `{"kind":"omitted","count":N}`.
- The same input gives the same output, in the same order.
- Exit status: 0 everything was read, 1 something was not, 2 wrong command line,
  130 or 143 interrupted.

A description to put in the agent's prompt or tool list:

```text
jsglean -u URL -jsonl -built -silent -max-time 60s -limit 200
  Lists the API requests a web app's front end can send, one JSON object a line:
  method, url, query and body parameter names. Run it once per app, before
  fuzzing paths. {x} is a value to fill in, {base} an API base to find out.
  If a last line has kind "omitted", raise -limit or use -summary. For what a
  signed-in user can reach, add -H 'Cookie: ...'. It sends no request to the
  endpoints it lists.
```

## Use it by hand

```sh
jsglean -u https://app.example.com                      # a page and every script it can load
jsglean -u https://app.example.com -H 'Cookie: sid=…'   # as a signed-in user
jsglean -u https://app.example.com -proxy http://127.0.0.1:8080  # through Burp or ZAP
jsglean -f dist -base https://app.example.com           # a build on disk
cat pages.txt | jsglean -jsonl -o routes.jsonl          # many pages
```

| Flag | |
| --- | --- |
| `-jsonl` | a JSON object a line |
| `-built` | only routes the code calls, without paths it merely mentions |
| `-context` | the line, the column and the code of each call |
| `-summary`, `-limit N` | counts and prefixes only; at most N routes |
| `-max-time 60s` | stop then, with what was found |
| `-max-memory 512M` | memory for reading scripts (default 2G) |
| `-rate N`, `-max-requests N` | requests a second to a host (10), and for a page (500) |
| `-scope origin\|site\|all` | where scripts may come from (default `site`) |
| `-proxy URL` | an HTTP or SOCKS5 proxy |

`jsglean -h` lists them all.

## What it does not do

- It reads the page you give it and does not follow links. Give it several
  pages, or a crawler's output, for a site made of many.
- It sees what the site sends you. A login page may load only the login's
  scripts: pass a cookie with `-H`.
- It cannot see APIs only the server calls.

## Authorized use only

Use it on systems you own or have permission to test.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md). Vulnerabilities: [SECURITY.md](SECURITY.md).
MIT licensed.
