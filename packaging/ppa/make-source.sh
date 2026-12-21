#!/usr/bin/env bash
# Builds the Launchpad PPA source package for Teambrew: a source tree with
# every build input vendored (Launchpad's builders have no network), the
# orig tarball, and an UNSIGNED .dsc/.changes for a local test build.
# The owner signs with debuild -S -sa -k<KEYID> (packaging/ppa/PPA.md).
#
#   packaging/ppa/make-source.sh            # -> out/teambrew-<ver>/ and out/*.dsc
#   SKIP_DSC=1 packaging/ppa/make-source.sh # tree and orig only
#
# Needs (on the machine that runs it, with network): git, cargo, npm, node
# (the version pinned below, e.g. from nvm), python3, dpkg-dev, xz, and
# the Electron zip in ~/.cache/electron (any `npm ci` in desktop/ without
# ELECTRON_SKIP_BINARY_DOWNLOAD leaves it there). Run from a clean checkout:
# the tree is `git archive HEAD`, so uncommitted changes are not included.
set -euo pipefail
repo=$(cd "$(dirname "$0")/../.." && pwd)
cd "$repo"

NODE_VERSION=24.13.0
ELECTRON_VERSION=$(python3 -c 'import json;print(json.load(open("desktop/package-lock.json"))["packages"]["node_modules/electron"]["version"])')
# 0.3.0-pre.3 -> 0.3.0~pre.3 (the ~ makes 0.3.0 itself sort higher, and the
# dot keeps it above the GitHub .deb, whose version is 0.3.0~pre.3).
CARGO_VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
UPSTREAM=${UPSTREAM:-${CARGO_VERSION/-/\~}}
DEB_VERSION=$(dpkg-parsechangelog -l packaging/ppa/debian/changelog -S Version)
case "$DEB_VERSION" in "$UPSTREAM"-*) ;; *) echo "debian/changelog version $DEB_VERSION does not match upstream $UPSTREAM" >&2; exit 1 ;; esac

OUT=${OUT:-$repo/out}
SRC=$OUT/teambrew-$UPSTREAM
ORIG=$OUT/teambrew_$UPSTREAM.orig.tar.xz
WORK=$OUT/.work
echo "Teambrew $CARGO_VERSION -> source package teambrew $DEB_VERSION"

if [ -f "$ORIG" ] && [ "${REUSE_ORIG:-1}" = 1 ]; then
  # Launchpad refuses a second, different orig tarball with the same name:
  # every later upload of this upstream version (another series, -1~ppa2)
  # must reuse this exact file.
  echo "Reusing $ORIG (REUSE_ORIG=0 to rebuild it)"
  rm -rf "$SRC"; mkdir -p "$SRC"
  tar -xJf "$ORIG" -C "$OUT"
else
  rm -rf "$SRC" "$WORK"; mkdir -p "$SRC" "$WORK"
  git archive --format=tar HEAD | tar -x -C "$SRC"
  # Not needed for the .deb build, and the snap/Windows bits only confuse.
  rm -rf "$SRC/spikes" "$SRC/packaging/snap"

  echo "== Rust crates (cargo vendor)"
  cargo vendor --locked --versioned-dirs "$SRC/vendor" > "$WORK/cargo-config.toml" 2> "$WORK/cargo-vendor.log"
  mkdir -p "$SRC/.cargo"
  cat > "$SRC/.cargo/config.toml" <<'TOML'
# Written by packaging/ppa/make-source.sh: build from vendor/ only.
[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"

[net]
offline = true
TOML
  # Stub the crates that are never built for x86_64 Linux (Windows, wasm,
  # macOS, dev-only): keep Cargo.toml so cargo can still resolve the whole
  # lockfile, drop their sources.
  cargo tree --locked --target x86_64-unknown-linux-gnu -e normal,build \
      --prefix none -p teambrew --format '{p}' \
    | sed -E 's/ \(.*//' | awk '{print $1"-"substr($2,2)}' \
    | grep -vE '^teambrew(-core)?-[0-9]' | sort -u > "$WORK/used.txt"
  python3 "$repo/packaging/ppa/stub-crates.py" "$SRC/vendor" "$WORK/used.txt"

  echo "== npm cache for ui/ and desktop/"
  for d in ui desktop; do
    mkdir -p "$WORK/npm/$d"
    cp "$d/package.json" "$d/package-lock.json" "$WORK/npm/$d/"
    (cd "$WORK/npm/$d" && ELECTRON_SKIP_BINARY_DOWNLOAD=1 npm ci --ignore-scripts \
       --no-audit --no-fund --cache "$WORK/npm-cache" >/dev/null)
  done
  rm -rf "$WORK/npm-cache/_logs" "$WORK/npm-cache/_update-notifier-last-checked"
  mkdir -p "$SRC/packaging/ppa/vendor"
  mv "$WORK/npm-cache" "$SRC/packaging/ppa/vendor/npm-cache"

  echo "== Node.js $NODE_VERSION"
  node_bin=${NODE_BIN:-$(command -v node)}
  [ "$("$node_bin" --version)" = "v$NODE_VERSION" ] || { echo "need node v$NODE_VERSION (NODE_BIN=...)"; exit 1; }
  node_root=$(cd "$(dirname "$(readlink -f "$node_bin")")/.." && pwd)
  nd="$WORK/node-v$NODE_VERSION-linux-x64"
  mkdir -p "$nd/bin" "$nd/lib/node_modules"
  cp "$node_root/bin/node" "$nd/bin/node"
  cp -a "$node_root/lib/node_modules/npm" "$nd/lib/node_modules/npm"
  rm -rf "$nd/lib/node_modules/npm/docs" "$nd/lib/node_modules/npm/man"
  # Python bytecode that node-gyp left behind holds this machine's paths.
  find "$nd" -name __pycache__ -prune -exec rm -rf {} +
  ln -s ../lib/node_modules/npm/bin/npm-cli.js "$nd/bin/npm"
  ln -s ../lib/node_modules/npm/bin/npx-cli.js "$nd/bin/npx"
  cp "$node_root/LICENSE" "$nd/LICENSE" 2>/dev/null || true
  tar -C "$WORK" --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 \
      -cJf "$SRC/packaging/ppa/vendor/node-v$NODE_VERSION-linux-x64.tar.xz" "node-v$NODE_VERSION-linux-x64"

  echo "== Electron $ELECTRON_VERSION"
  zip=$(ls ~/.cache/electron/*/electron-v"$ELECTRON_VERSION"-linux-x64.zip 2>/dev/null | head -1 || true)
  [ -n "$zip" ] || { echo "electron-v$ELECTRON_VERSION-linux-x64.zip not in ~/.cache/electron: run npm ci in desktop/ once"; exit 1; }
  mkdir -p "$SRC/packaging/ppa/vendor/electron"
  cp "$zip" "$SRC/packaging/ppa/vendor/electron/"

  # Nothing from this machine may go into a public upload: no path under
  # this home folder, and no non-empty .npmrc (where npm keeps tokens).
  leaks=$( { grep -ral -e "$HOME" "$SRC/vendor" "$SRC/packaging/ppa/vendor/npm-cache" "$nd" || true;
             find "$SRC/vendor" "$SRC/packaging/ppa/vendor/npm-cache" "$nd" -name .npmrc -size +0 || true; } )
  if [ -n "$leaks" ]; then
    echo "vendored files that name $HOME or carry an .npmrc:" >&2
    echo "$leaks" | head >&2
    exit 1
  fi
  ( cd "$SRC/packaging/ppa/vendor" && sha256sum "node-v$NODE_VERSION-linux-x64.tar.xz" electron/*.zip > SHA256SUMS )

  echo "== orig tarball"
  tar -C "$OUT" --sort=name --owner=0 --group=0 --numeric-owner --mtime=@0 \
      --anchored --exclude="teambrew-$UPSTREAM/debian" -cf - "teambrew-$UPSTREAM" | xz -T0 -6 > "$ORIG"
  rm -rf "$WORK"
fi

rm -rf "$SRC/debian"
cp -a packaging/ppa/debian "$SRC/debian"
du -sh "$ORIG"

if [ "${SKIP_DSC:-0}" != 1 ]; then
  # Unsigned, for the local test build. The owner's signed build is
  # `debuild -S -sa -k<KEYID>` in the same folder (PPA.md).
  (cd "$SRC" && dpkg-buildpackage -S -sa -us -uc -d -nc)
  ls -la "$OUT"/teambrew_"$DEB_VERSION"*
fi
echo "Source tree: $SRC"
