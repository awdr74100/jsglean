# jsglean

Recovers the API a web front end really calls: whole path, method and parameter
names, put together across modules and bundles. No browser, no scripts run, one
binary. Made to be called by agents and scripts as well as by people.

```js
// config.js
export const BASE = "/api/v2";
// client.js
import { BASE } from "./config.js";
export const api = axios.create({ baseURL: BASE });
// users.js
import { api } from "./client.js";
export const rename = (id, name) => api.patch("/users/" + id, { name });
```

```console
$ jsglean -f src -base https://app.example.com
PATCH https://app.example.com/api/v2/users/{x}
```

## Use

```sh
jsglean -u https://app.example.com                      # a page and every script it can load
jsglean -f dist -base https://app.example.com           # a build on disk
jsglean -u https://app.example.com -max-time 60s -jsonl # for an agent: bounded, a JSON object a line
jsglean -u https://app.example.com -summary             # counts and path prefixes first
```

It sends GET requests for pages and scripts only, and never calls the routes it
finds. Only read sites you are allowed to test.

A result that is not whole says so: exit status 1, a warning on standard error
and, with `-jsonl`, a last object of kind `incomplete` with the reasons.

## Build

```sh
cargo build --release   # target/release/jsglean
just check              # every gate a change must pass
```

`just check` needs just, typos-cli, cargo-deny, cargo-shear and cargo-nextest.

## Flags

```text
jsglean finds the API routes a web app's JavaScript calls: whole path, method
and parameter names, put together across modules and bundles. It reads scripts
and never runs them, and asks a site for its pages and scripts only.

Usage:
  jsglean -u URL [flags]
  jsglean -f PATH [-base URL] [flags]
  cat pages.txt | jsglean [flags]

Input:
  -u URL             page to read; repeatable
  -l FILE            file of pages, one a line; - is standard input
  -f PATH            script, or a directory of them, to read from disk;
                     repeatable; - is standard input
  -base URL          with -f, the address routes are resolved against

Output:
  -jsonl             a JSON object a line: url, method, kind, source, page,
                     query, body
  -built             only routes the code calls, without paths it only mentions
  -context           where each route is called: line, column and the code there
  -limit N           print at most N routes, and say how many were left out
  -summary           print counts and the most frequent path prefixes instead
  -o FILE            write to FILE instead of standard output
  -silent            no warnings on standard error

Limits:
  -max-time D        end after D, such as 60s, with what was found; 0 is no
                     limit (default 0)
  -max-memory SIZE   memory for reading scripts, such as 512M; 0 is no limit
                     (default 2G)
  -max-requests N    requests for a page, its scripts included (default 500)
  -c N               pages fetched at once (default 10)
  -rate N            requests a second to a host (default 10)
  -timeout D         time for one request (default 10s)

Requests:
  -scope SCOPE       scripts fetched: origin, site (the registrable domain) or
                     all (default site)
  -H 'NAME: VALUE'   header sent to the page's site only; repeatable
  -proxy URL         http, https, socks5 or socks5h proxy; the environment's
                     otherwise
  -insecure          accept any TLS certificate
  -user-agent NAME   default jsglean and its version

  -version           print the version
  -h                 print this help

A route is "built" when the code calls it, "partial" when it follows a base
read at run time, written {base}, and "literal" when a script only mentions the
path. {x} stands for a part that varies. With -jsonl, a last object of kind
"incomplete" or "omitted" says what was not read or not printed.

Exit status: 0 when everything was read, 1 when something was not, 2 for a
wrong command line, 130 or 143 when interrupted.
```

How it works, what was measured and what it does not do: [SPEC.md](SPEC.md).
