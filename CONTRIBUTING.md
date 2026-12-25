# Contributing

Thanks for helping. The most useful thing you can send is the smallest
JavaScript that gives a wrong route, or misses one, and the route you expected.

## Development

[rustup](https://rustup.rs) installs the toolchain `rust-toolchain.toml` names.
A C compiler is needed too, and:

```sh
cargo install --locked just typos-cli cargo-deny cargo-shear cargo-nextest
just check   # what CI runs
```

[AGENTS.md](AGENTS.md) explains how the reader works and how to add a rule; it
is written for coding agents and serves people as well.

## What a change must show

- **Equal or better.** No route found before is lost without a written reason.
- **No guessing.** A route is reported only where the code shows it.
- **No rule for one app.** Rules follow the language, bundlers and HTTP clients.
- **Tests both ways.** Each rule has a case that finds a route and one, changed
  in one place, that must not.

## Commits and pull requests

[Conventional Commits](https://www.conventionalcommits.org/): `type(scope): subject`.
PRs are squash-merged and the title becomes the commit on `main`, so the title
is checked.

**Type:** `feat` `fix` `perf` `refactor` `docs` `test` `ci` `build` `chore` `style`.
Type a revert by its effect.

**Scope (required):**

| Scope | Covers |
| --- | --- |
| `resolve` | What is read from scripts: values, modules, bundlers, clients |
| `fetch` | What is requested: pages, scripts, scope, headers, limits |
| `cli` | The command: flags, output, exit status, the worker process |
| `deps` | Dependency updates |
| `repo` | CI, release tooling, repository documents |

**Subject:** imperative, lowercase first letter, no period.

## License

By contributing you agree that your contributions are licensed under the
[MIT License](LICENSE).
