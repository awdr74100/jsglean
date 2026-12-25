# jsglean — guide for coding agents

jsglean recovers the API a web front end calls by reading its JavaScript: whole
path, method and parameter names, followed across modules and bundles. It never
runs a script and opens no browser. Security teams, their scanners and their AI
agents shell out to it, so the command line and its output are the product.

Talk to the maintainer in Traditional Chinese (Taiwan). Everything in the
repository is English.

[README.md](README.md) says what users are promised. Keep it true.

## Commands

```sh
just check      # every gate: format, spelling, clippy, licenses, unused crates, tests
just test       # the tests alone
just fmt        # format
just bless      # write what is read now into the case file; read the diff
cargo nextest run --release NAME        # tests whose name contains NAME
```

Try a rule on a script without a file, before and after a change:

```sh
echo 'const c=axios.create({baseURL:"/api"});c.get("/users/"+id)' \
  | cargo run -q --release -- -f - -base https://app.test -context
```

Use release builds: debug ones are many times slower on real bundles.

## How a route is found

1. `cli/main.rs` takes the input. `fetch/` collects a page's scripts;
   `loads.rs` names the ones each script loads in turn, by tokens alone.
2. `worker.rs` hands them to a child process of the same binary (`--worker`).
   The parent keeps the time and the memory, and starts another child without
   the script at fault when one dies.
3. In the child, `lower.rs` parses each script with oxc and keeps the compact
   form of `ir.rs`. The syntax tree is dropped at once.
4. `world.rs` links the scripts: ES modules, webpack and Turbopack tables.
5. `find.rs` goes through the calls. For each that may send a request it asks
   `eval.rs` what the address, the method and the options are, and where a
   parameter decides, tries the callers of the function (`expand`).
6. `apis.rs` finds APIs that are described rather than called: endpoint
   definitions, typed procedures, GraphQL clients, generated clients, forms.
7. `shape.rs` turns the pieces of an address into a route or refuses it.
   `literal.rs` adds paths only written out. `cli/output.rs` prints.

## Values

The evaluator is where most mistakes are made. An expression has a *set* of
values (`Vals`); an address is a list of pieces (`Text` of `Part`).

- `Val::Open(f)`: a parameter of `f`, and no call of `f` is being read. It is
  not a dead end: `expand` binds the callers of `f` and asks again.
- `Val::Unknown`: nothing more can be learnt. Never return it where `Open` is
  meant, or the callers are not tried.
- `Val::Undef`: known to be absent. Never return it for what is merely not
  seen, such as a member a framework may add: `a || b` then takes `b`.
- `Val::Extern(name)`: a global or something imported from outside.
- `Base::Unknown` makes a route *partial* (`{base}`); `Base::None` puts it on
  the page's origin. Choose `Unknown` when a base exists and cannot be read.

A request seen before its address is known is kept with `bare: true`, not
dropped: dropping it also ends the search through its callers.

## Rules

- **A wrong route is worse than a missing one.** What is not known is `{x}`,
  `{base}`, or left out.
- **General rules only.** A rule follows the language, a bundler's output or a
  client's documented interface, and rests on what minifiers keep: property
  names, option keys, strings, call shapes. Never a local name, and never one
  application, site or benchmark.
- **Bounded.** Every search has a limit, a constant with a comment at the top
  of its file. A new loop over calls, callers or values needs one too.
- **Deterministic.** The same input gives the same output with any number of
  threads. Never let the order of a hash map reach the output, and do not
  derive `CHUNK` or any limit from the machine.
- **Nothing a site sends may end the program.** Code outside the worker must
  not recurse on input: `loads.rs` and `fetch/html.rs` work in one pass.

## Adding or changing a rule

1. Reduce the case to the smallest script and run it as above.
2. Decide the layer: what an expression is worth (`eval.rs`), what counts as a
   request (`find.rs`), a described API (`apis.rs`), or linking (`world.rs`).
3. Append two cases to `tests/fixtures/cases.jsonl`: one where the route is
   found, and one, changed in a single place, where it must not be. Write
   `name`, `scripts` (`"1.js: text"`), and empty `routes` and `partial`; then
   `just bless`, and check that only what you meant has changed. The cases do
   not hold parameter names: test those in `tests/cli.rs`.
4. Remove your guard and see the second case fail. Put it back.
5. `just check`.

Real bundles show what small cases do not: run both benchmarks in
[bench](bench/README.md). No total may drop and noise may not rise. They are
built with Docker; say so if you could not run them. When a total changes, update
the tables in `bench/README.md` and `README.md`.

## Boundaries

A change to any of these is a change of design: raise it first.

- **Requests:** GET only, within `-scope`, `-rate` and `-max-requests`. A route
  that was found is never requested.
- **Headers** given with `-H` go to the page's own site only, never from HTTPS
  down to HTTP.
- **Private addresses** are never reached for a public page. The check is on
  the address connected to, after the name is resolved.
- **Command line:** flags, the JSONL keys, and exit status 0, 1, 2, 130, 143
  are what agents rely on. Add, do not change. Routes go to standard output,
  warnings to standard error.
- An incomplete result says so: exit status 1, a warning, and an `incomplete`
  object with `-jsonl`.
- `src/cli/usage.txt` is the help. The README shows its common flags: change
  both.

## Known limits

Known and accepted for now; a general fix is welcome.

- Only the page given is read, with every script it can load. Links are not
  followed.
- An interceptor that returns a new object with another base is not followed.
- An options object handed to another function, or overridden by a spread that
  is not known, keeps the values that are known.
- More than 64 MB of scripts on disk are read in parts, and calls between the
  parts are not followed (`TOGETHER` in `cli/main.rs`).

## Releasing

`just release` runs `scripts/release.sh`, for maintainers at a terminal: it
offers the version git-cliff infers, runs `just check`, writes the version and
`CHANGELOG.md`, commits, tags, and asks before pushing. The tag starts
`release.yml`: six targets, each built and tested on a machine of its own kind
(Linux as static musl binaries), summed, attested, published together. Run that
workflow by hand to build them all and publish nothing.

`CHANGELOG.md` is written from commits by git-cliff (`cliff.toml`). Do not edit
the section of a release that is not out yet.

## Conventions

- Comments are short and say why, not what.
- `unsafe` is forbidden. A lint is fixed, or excepted at the spot with
  `#[expect(…, reason = "…")]`; the few crate-wide exceptions and their reasons
  are in `Cargo.toml`.
- Test names say what holds: `headers_stay_on_the_site`.
- A new dependency needs a reason in the pull request, and a license
  `deny.toml` allows.
- Commits and PR titles: `type(scope): subject`, scopes in
  [CONTRIBUTING.md](CONTRIBUTING.md). Do not push, tag or publish unless asked.
- Notes and plans that are not for users go in `.local/`, which git ignores.
