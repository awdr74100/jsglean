#!/bin/sh
# Build every front end in apps.tsv, each at its pinned commit and in a
# container of its own: no capabilities, the source read-only, only the build
# output written back. A front end that lives in a directory of a larger
# repository is built there. Dependencies are installed with the network, in a
# volume of the app's own, with telemetry and browser downloads turned off;
# the build then runs with no network at all, so that what it does on its own
# reaches nothing. Output goes to work/dist/NAME. Names given as arguments
# build only those.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$here/work
mkdir -p "$work/src" "$work/dist" "$work/logs"
grep -v '^#' "$here/apps.tsv" | while IFS="$(printf '\t')" read -r name repo commit image dir out install build; do
  if [ $# -gt 0 ]; then
    case " $* " in *" $name "*) ;; *) continue ;; esac
  fi
  src=$work/src/$name
  if [ ! -d "$src/.git" ]; then
    git init -q "$src"
    git -C "$src" remote add origin "$repo"
  fi
  git -C "$src" fetch -q --depth 1 origin "$commit"
  git -C "$src" checkout -q --force FETCH_HEAD
  git -C "$src" submodule -q update --init --depth 1 --recursive
  rm -rf "$work/dist/$name"
  mkdir -p "$work/dist/$name"
  vol=jsglean-wrappers-$name
  docker volume rm -f "$vol" >/dev/null
  docker volume create "$vol" >/dev/null
  env="-e CI=false -e COREPACK_ENABLE_DOWNLOAD_PROMPT=0 -e COREPACK_HOME=/w/.corepack \
    -e NEXT_TELEMETRY_DISABLED=1 -e NG_CLI_ANALYTICS=false -e DO_NOT_TRACK=1 \
    -e PUPPETEER_SKIP_DOWNLOAD=1 -e PUPPETEER_SKIP_CHROMIUM_DOWNLOAD=1 -e CYPRESS_INSTALL_BINARY=0"
  # shellcheck disable=SC2086 # $env is a list of options
  if docker run --rm --cap-drop ALL --security-opt no-new-privileges $env \
    -v "$src:/src:ro" -v "$vol:/w" "$image" sh -c "
      cp -r /src/. /w/ && cd /w/$dir && rm -rf /w/.git node_modules && $install" >"$work/logs/$name.log" 2>&1 &&
    docker run --rm --cap-drop ALL --security-opt no-new-privileges $env --network none \
      -v "$vol:/w" -v "$work/dist/$name:/out" "$image" sh -c "
      cd /w/$dir && $build && cp -r $out/. /out/" >>"$work/logs/$name.log" 2>&1; then
    echo "$name: $(find "$work/dist/$name" -name '*.js' | wc -l | tr -d ' ') scripts"
  else
    echo "$name: build failed, see $work/logs/$name.log" >&2
  fi
  docker volume rm -f "$vol" >/dev/null
done
