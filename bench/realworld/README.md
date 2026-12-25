# RealWorld benchmark

Fifteen front ends of the same app — the [RealWorld](https://github.com/gothinkster/realworld)
"Conduit" clone, written by different authors — each calling the same
documented API. They cover webpack 3 and 4, esbuild, Vite 3, 5, 7 and 8
(with Rollup and with rolldown), frameworks that render on the server as
well as in the browser, and the most common ways of calling an API:
wrapper functions, `axios.defaults.baseURL`, constants imported into
templates, an Angular interceptor, generated clients, services split into
lazily loaded chunks, islands.

| Front end | Framework | Bundler | What its client calls |
| --- | --- | --- | --- |
| `gothinkster_react-redux-realworld-example-app` | React, Redux | webpack 3 (CRA 1) | all of the API |
| `angelguzmaning_ts-redux-react-realworld-example-app` | React, Redux | webpack 4 (CRA 4) | all of the API |
| `reck1ess_next-realworld-example-app` | Next.js 9 | webpack 4 | all of the API |
| `gothinkster_angular-realworld-example-app` | Angular 21 | esbuild | all of the API |
| `gothinkster_vue-realworld-example-app` | Vue 2 | Vite 8 (rolldown) | all of the API |
| `mutoe_vue3-realworld-example-app` | Vue 3 | Vite 8 (rolldown) | all of the API |
| `sveltejs_realworld` | SvelteKit | Vite 7 (Rollup) | none: server only |
| `deysan_tanstack-start-realworld` | TanStack Start 1.170 (Router, Query) | Vite 8 (rolldown) | none: server functions only |
| `iancharlesdouglas_ng-realworld-ssr` | Angular 18 with SSR and prerendering | esbuild | 17 of 19 routes |
| `cjfff_realworld-remix` | React Router 7, framework mode | Vite 7 (Rollup) | none: loaders and actions only |
| `joma1021_realworld-remix` | React Router 8, framework mode | Vite 7 (Rollup) | none: loaders and actions only |
| `bogdan0083_nuxt3-realworld-app` | Nuxt 3.11 | Vite 5 (Rollup) | all of the API |
| `phillipbaird_realworld-solidstart` | SolidStart 0.1 (beta) | Vite 3 (Rollup) | all of the API |
| `joma1021_realworld-qwik` | Qwik City 1.20 | Vite 7 (Rollup) | 17 of 19 routes |
| `joma1021_realworld-astro` | Astro 7, Preact islands | Vite 8 (rolldown) | 8 of 19 routes, the islands' |

| File | Role |
| --- | --- |
| `apps.tsv` | Each front end: repository, pinned commit, Node image, build output - what a browser downloads - and, for a build that needs it, the network it is built with |
| `truth.json` | The API routes each front end's client calls, written from its source before jsglean ran |
| `build.sh [NAME ...]` | Clones each front end (or those named) at its commit, with its submodules, installs its dependencies with the network, and builds it with none, in containers of its own |
| `score.py` | Runs jsglean on each build and scores it against `truth.json` |

```sh
bench/realworld/build.sh                      # needs Docker; output in work/
python3 -I bench/realworld/score.py [BINARY]  # builds jsglean when no binary is given
```

For each front end, `score.py` counts the API paths found, the routes
found with the right method, and routes reported that are not in the API
(`noise`), beside a baseline of reading literal path strings alone.

A framework that renders on the server may call the API from code that
never reaches the browser, and only the client is scored. The SvelteKit,
TanStack Start and both React Router apps call it from the server alone,
so their clients are scored for noise only; the Angular SSR, Qwik and
Astro apps call part of it from the browser, and are scored on that part
(`api` in `truth.json` lists it). What a client calls on its own server -
a React Router resource route, Qwik's sign-in endpoint - is listed as
`own`: neither wanted nor noise.

The build runs with no network, so that pre-rendering - which made the
Angular SSR app call its API while it was built - and telemetry reach
nothing. Only `gothinkster_angular-realworld-example-app` is built with
the network: Angular inlines the Google Fonts stylesheet its page links
to, and fails without it. `npm install` reads `package-lock.json` and
ignores a pnpm lockfile, so the apps that have only one - SvelteKit, Vue 3,
React Router 7, SolidStart - get the newest versions their `package.json`
allows.
