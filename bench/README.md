# Benchmarks

How much of a front end's API is found, scored against the requests written down
from each app's source. Every app is a public repository at a pinned commit,
built for production and read as its minified output.

| Set | Apps | Routes |
| --- | --- | --- |
| [`realworld`](realworld) | 15 front ends of one app: React, Vue, Angular, Next.js, Nuxt, SvelteKit, SolidStart, Qwik, Astro and more | 194 |
| [`wrappers`](wrappers) | 11 front ends that call their API through a client of their own | 216 |

## Results

jsglean 0.1.0 and [jsluice](https://github.com/BishopFox/jsluice), 2026-12-25:

| | jsglean | jsluice | jsluice, `ALL=1` |
| --- | --- | --- | --- |
| `realworld`: paths | **122 / 122** | 25 / 122 | 37 / 122 |
| `realworld`: with the method | **192 / 194** | 0 / 194 | 0 / 194 |
| `realworld`: not in the API | **28** | 127 | 582 |
| `wrappers`: paths | **214 / 216** | 21 / 216 | 23 / 216 |
| `wrappers`: with the method | **214 / 216** | 0 / 216 | 0 / 216 |
| `wrappers`: wrong base | **0** | 28 | 61 |
| `wrappers`: other noise | **21** | 279 | 1485 |

Time and the largest process's memory, median of five, on an Apple M2 Max:

| Build | jsglean | jsluice | jsluice `-c 12` |
| --- | --- | --- | --- |
| light-blue-vue, 8.5 MB | **0.46 s**, 204 MB | 2.26 s, **149 MB** | 0.58 s, 325 MB |
| pocketbase-ui, 3.5 MB | 0.78 s, **139 MB** | 1.32 s, 188 MB | **0.52 s**, 206 MB |
| iview-admin, 3.4 MB | **0.23 s**, **116 MB** | 1.01 s, 158 MB | 0.32 s, 222 MB |

## Read them with care

- jsglean's rules were improved with these apps at hand. Expect less on others.
- The two tools do different jobs. jsluice lists the URLs it sees in one file at
  a time, and finds secrets too; it does not set out to join a base to a path
  across files, which is what these sets ask for.
- jsluice reads methods where a call states them. These apps put their calls
  behind a wrapper, so it reports none of theirs.

## Run them

```sh
bench/realworld/build.sh    # needs Docker
bench/wrappers/build.sh
python3 -I bench/realworld/score.py
python3 -I bench/wrappers/score.py

go install github.com/BishopFox/jsluice/cmd/jsluice@latest
python3 -I bench/wrappers/score.py bench/jsluice.py
```

[`jsluice.py`](jsluice.py) says how its output is read. `ALL=1` also counts the
plain strings it lists.
