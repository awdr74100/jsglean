# jsglean — guide for coding agents

Recovers the API a web front end calls by reading its JavaScript, never running
it. Read [SPEC.md](SPEC.md) first: the contract, the design and its limits.

Talk to the maintainer in Traditional Chinese (Taiwan). Everything in the
repository is English.

## Layout

| Path | Role |
| --- | --- |
| `src/lower.rs`, `src/ir.rs` | From oxc's tree to the compact form kept of a script. |
| `src/world.rs` | The scripts linked: ES modules and bundlers' module tables. |
| `src/eval.rs` | Values of expressions, on demand. |
| `src/find.rs`, `src/apis.rs` | Requests sent, and APIs described rather than called. |
| `src/shape.rs`, `src/literal.rs` | What is a route; paths only written out. |
| `src/loads.rs`, `src/fetch/` | The scripts a page can load, and fetching them. |
| `src/worker.rs` | Reading in a process of its own, bounded in time and memory. |
| `src/cli/` | The command: flags, input, output. |

## Rules

- A wrong route is worse than a missing one.
- Rules are general: the language, a bundler's output, a client's documented
  interface. Never one application, site or benchmark.
- The same input gives the same output, whatever the number of threads.
- Every new rule has a case in `tests/fixtures/cases.jsonl` that finds a route
  and one that must not. `just bless` writes what is read now: read the
  difference before keeping it.

## Done means

`just check` passes. A lint is fixed, or excepted at the spot with
`#[expect(…, reason = "…")]`; crate-wide exceptions are in `Cargo.toml` with
their reason.
