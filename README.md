# jsglean

[![CI](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml/badge.svg)](https://github.com/awdr74100/jsglean/actions/workflows/ci.yml)

**Give it a URL. Get back the API the front end calls: whole path, method and
parameters.**

A web app's JavaScript knows every endpoint the app uses, including those behind
pages you have not opened. But it hardly ever writes one down whole. The base is
in one module, the method in another, the path in a third:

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

Search that for strings that look like paths and you get pieces. jsglean follows
the code and gives you requests:

| Searching for strings | jsglean |
| --- | --- |
| `/api/v2` | `GET /api/v2/users/{x}`, query `expand` |
| `/users/` | `PATCH /api/v2/users/{x}`, body `name` |
| `/users/${id}?expand=roles` | |

It does the same after a bundler has renamed everything and split it into
hundreds of files.

## Why jsglean

- **It follows the code.** Through imports, webpack and Turbopack modules,
  wrappers, classes and clients such as axios, to where the request is sent.
- **It finds code that has not loaded yet.** One URL is enough: it also fetches
  the chunks the app would load on other pages.
- **It says what it does not know.** A part that varies is `{x}`. A base only
  known at run time is `{base}`. It leaves a route out sooner than guess.
- **It is safe to point at a site you do not trust.** Scripts are read, never
  run, in a separate process with a memory limit. There is no browser.
- **It is quiet.** It fetches the page and its scripts with GET, at a limited
  rate. It never calls the routes it finds.
- **It is one binary**, with output made for programs.

On 19 deployed open-source apps, scored against their own API documents, it
found 2469 of 3803 documented routes with the right method. No front end calls
every route its server has, so that is a floor and not a rate of success. Some
rules were improved on these same apps, so expect less on others.

## Install

From source, with [Rust](https://rustup.rs) and a C compiler:

```sh
cargo install --locked --git https://github.com/awdr74100/jsglean
```

## Use

```sh
jsglean -u https://app.example.com                      # a page and every script it can load
jsglean -f dist -base https://app.example.com           # a build on disk
jsglean -u https://app.example.com -H 'Cookie: sid=…'   # as a signed-in user
cat pages.txt | jsglean -jsonl -o routes.jsonl          # many pages
```

Only read sites you are allowed to test.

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

## For agents and scripts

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

## What it does not do

- It reads the page you give it and does not follow links. Give it several
  pages, or a crawler's output, for a site made of many.
- It sees what the site sends you. A login page may load only the login's
  scripts: pass a cookie with `-H`.
- It cannot see APIs only the server calls.

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md). Vulnerabilities: [SECURITY.md](SECURITY.md).
MIT licensed.
