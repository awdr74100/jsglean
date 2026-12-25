#!/bin/sh
# Install jsglean on Linux or macOS: download the release for this machine,
# check it against the release's checksums, and put it in a directory.
#
#   JSGLEAN_VERSION      a version such as 0.1.0 (default: the latest)
#   JSGLEAN_INSTALL_DIR  where to (default: ~/.local/bin)
#   JSGLEAN_DOWNLOAD     another place that holds the release's files
set -eu

# all in a function, so a download cut short runs nothing
main() {
  repo=https://github.com/awdr74100/jsglean
  dir=${JSGLEAN_INSTALL_DIR:-$HOME/.local/bin}

  case $(uname -s) in
    Linux) os=unknown-linux-musl ;;
    Darwin) os=apple-darwin ;;
    *) die "no binary for $(uname -s); see $repo#install" ;;
  esac
  case $(uname -m) in
    x86_64 | amd64) arch=x86_64 ;;
    arm64 | aarch64) arch=aarch64 ;;
    *) die "no binary for $(uname -m); see $repo#install" ;;
  esac
  # a shell under Rosetta says x86_64 on an Apple silicon machine
  if [ "$os" = apple-darwin ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then
    arch=aarch64
  fi

  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  trap 'exit 1' HUP INT TERM

  version=${JSGLEAN_VERSION:-}
  version=${version#v}
  if [ -n "${JSGLEAN_DOWNLOAD:-}" ]; then
    from=$JSGLEAN_DOWNLOAD
  elif [ -n "$version" ]; then
    from=$repo/releases/download/v$version
  else
    from=$repo/releases/latest/download
  fi

  get "$from/checksums.txt" "$tmp/checksums.txt" || die "no release found at $from"
  line=$(grep -E "^[0-9a-f]{64} [ *]jsglean-[0-9A-Za-z.+-]+-$arch-$os\.tar\.gz\$" "$tmp/checksums.txt") ||
    die "the release has no binary for $arch-$os"
  want=${line%% *}
  file=${line##*[ *]}
  get "$from/$file" "$tmp/$file" || die "could not download $from/$file"
  if command -v sha256sum >/dev/null; then
    got=$(sha256sum "$tmp/$file")
  else
    got=$(shasum -a 256 "$tmp/$file")
  fi
  [ "${got%% *}" = "$want" ] || die "$file does not match its checksum; nothing was installed"

  tar xzf "$tmp/$file" -C "$tmp" jsglean
  mkdir -p "$dir"
  # moved into place, so a jsglean that is running is not written over
  cp "$tmp/jsglean" "$dir/.jsglean.new"
  chmod 755 "$dir/.jsglean.new"
  mv -f "$dir/.jsglean.new" "$dir/jsglean"
  echo "Installed $("$dir/jsglean" -version) to $dir/jsglean"
  case :$PATH: in
    *":$dir:"*) ;;
    *) echo "$dir is not in your PATH. Add it: export PATH=\"$dir:\$PATH\"" ;;
  esac
}

die() {
  echo "install: $*" >&2
  exit 1
}

get() {
  if command -v curl >/dev/null; then
    curl -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null; then
    wget -qO "$2" "$1"
  else
    die "needs curl or wget"
  fi
}

main
