# Wrapper benchmark

Eleven real open-source front ends that call their API through a client of
their own - an object literal, a class instance, a service class - rather
than through an HTTP library directly. Such a client usually holds the base
(`this.baseUrl`, `this.instance = axios.create({baseURL})`, a class field)
and its methods take the rest of the path, so a route is only right when the
base the client adds is joined to the path its caller wrote.

| File | Role |
| --- | --- |
| `apps.tsv` | Each front end: repository, pinned commit, image, directory, build output, install and build command |
| `truth.json` | Every request each front end makes through its client, written from its source before jsglean ran |
| `build.sh [NAME ...]` | Clones each front end (or those named) at its commit and builds it in a container of its own |
| `score.py` | Runs jsglean on each build and scores it against `truth.json` |

```sh
bench/wrappers/build.sh                      # needs Docker; output in work/
python3 -I bench/wrappers/score.py [BINARY]  # builds jsglean when no binary is given
```

| App | Framework, bundler | Shape |
| --- | --- | --- |
| [iview-admin](https://github.com/iview/iview-admin) | Vue 2, webpack 4, Babel to ES5 | `new HttpRequest(baseUrl)`: a class given its base in the constructor; `axios.request({url, method})` |
| [pure-admin-thin](https://github.com/pure-admin/pure-admin-thin) | Vue 3, Vite 7 | `new PureHttp()`: a static axios instance; `get`/`post` delegate to `this.request(method, url)` |
| [light-blue-vue](https://github.com/flatlogic/light-blue-vue) | Vue 3 (TS), Vite 7 | `new HttpClient(config.baseURLApi)`: `this.instance = axios.create({baseURL})` in the constructor |
| [react-18-redux-registration-login-example](https://github.com/cornflourblue/react-18-redux-registration-login-example) | React 18, webpack 5 (CRA) | `fetchWrapper = {get: request('GET'), ...}`: an object literal of curried functions |
| [next-js-11-registration-login-example](https://github.com/cornflourblue/next-js-11-registration-login-example) | Next 11, webpack 5 | `fetchWrapper = {get, post, put, delete: _delete}`; the base is Next's runtime config: unknown |
| [connect](https://github.com/commaai/connect) | React 18, Vite 5 | `class ApiRequest`: three instances with three bases, called from object literals |
| [spring-petclinic-angular](https://github.com/spring-petclinic/spring-petclinic-angular) | Angular 22, esbuild | `@Injectable` services: class field `entityUrl = environment.REST_API_URL + 'owners'`, `inject(HttpClient)` |
| spring-petclinic-angular (2019) | Angular 6, webpack 4, TS to ES5 | the same services compiled to ES5, the client a constructor parameter property |
| [jhipster-sample-app-vuejs](https://github.com/jhipster/jhipster-sample-app-vuejs) | Vue 3 (TS), Vite 8 (rolldown) | service classes with a module constant base, a helper that joins an array, `this.axios` |
| [pocketbase](https://github.com/pocketbase/pocketbase) `ui/` | Svelte 4, Vite 5 | the official SDK: `new PocketBase(base)` creates service objects that extend a CRUD base class and name their path in a getter |
| [woodpecker](https://github.com/woodpecker-ci/woodpecker) `web/` | Vue 3 (TS), Vite 8 (rolldown) | `class WoodpeckerClient extends ApiClient`, `this._get(path)`; the base is written into the page: unknown |

They are admin templates and starter kits (iview-admin, pure-admin-thin,
light-blue-vue), tutorial and reference apps (the two registration
examples, Spring PetClinic, a JHipster sample) and products (comma connect,
PocketBase, Woodpecker CI), all under the MIT or Apache 2.0 licence. The
older PetClinic build is the same app at a 2019 commit, kept for the ES5
classes TypeScript wrote then. The PocketBase UI is pinned to the last
commit before it was rewritten without Svelte.

For each front end, `score.py` counts the truth routes found with the right
method, those whose path was found with any method or none, routes printed
without their base or on a wrong base (`wrong`), routes whose base is known
only at run time printed anyway with a base made up for them (`unknown base
printed`), and anything else printed (`noise`). Requests the app makes
outside its client, and code that is built but never called, are listed as
`other` and count neither way. Noise includes requests that third-party
libraries make (an analytics or push SDK, a spell-checker's dictionary):
the truth covers each app's own code.

Builds are pinned by lockfile where the repository has one. iview-admin has
none and is installed with `npm install --before` its last commit; the 2019
PetClinic is installed from its `yarn.lock` with install scripts off, so
that no native module is built.
