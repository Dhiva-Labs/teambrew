# Publishing Teambrew to the Launchpad PPA

The PPA is `ppa:dhiva-labs/apps`, the same one SecureShell Go uses. One
source package, `teambrew`, builds two binary packages:

| Package            | What it installs |
|--------------------|------------------|
| `teambrew`         | `/usr/bin/teambrew` (the team server, office server and admin commands), the systemd units `teambrew.service` and `teambrew-office.service` (installed disabled), the `teambrew` system user, `/etc/teambrew`, `/var/lib/teambrew`, `/var/lib/teambrew-office` |
| `teambrew-desktop` | the desktop app in `/opt/Teambrew` (Electron), `/usr/bin/teambrew-desktop`, the menu entry and icons, and an AppArmor profile so Electron's sandbox works on Ubuntu 24.04. It depends on `teambrew` and replaces `crewline-desktop`. |

Only the owner of the Dhiva-Labs GPG key can sign and upload. Everything
before that is prepared by `packaging/ppa/make-source.sh`.

## 1. Build the source tree (any machine with network)

Launchpad's builders have **no network**, so the source package carries
every build input. From a clean checkout of the commit you want to ship:

```bash
cd ~/dhiva-labs/crewline-wt/ppa     # the packaging/ppa branch (or main, once merged)
export PATH=$HOME/.cargo/bin:$PATH  # cargo
nvm use 24.13.0                     # the Node version debian/rules pins
packaging/ppa/make-source.sh
```

It writes, under `out/` (gitignored):

```
out/teambrew-0.3.0~pre2/                       the source tree, debian/ included
out/teambrew_0.3.0~pre2.orig.tar.xz            ~245 MB
out/teambrew_0.3.0~pre2-1~ppa1.dsc             unsigned, for a local test build
out/teambrew_0.3.0~pre2-1~ppa1.debian.tar.xz
out/teambrew_0.3.0~pre2-1~ppa1_source.changes  unsigned
```

What goes into the orig tarball (see `debian/rules` for how each is used):

| Path in the tree | What | Size |
|---|---|---|
| `vendor/` + `.cargo/config.toml` | `cargo vendor` of Cargo.lock. Crates that never build for x86_64 Linux (Windows, wasm, macOS) are stubbed to their `Cargo.toml` by `stub-crates.py`. | ~240 MB unpacked |
| `packaging/ppa/vendor/npm-cache/` | an npm cache holding exactly `ui/package-lock.json` and `desktop/package-lock.json` (`npm ci --offline` reads it) | ~77 MB |
| `packaging/ppa/vendor/node-v24.13.0-linux-x64.tar.xz` | Node.js 24.13.0 (`node` and `npm`). Noble's nodejs is 18.19, too old for vite 8 (needs 20.19+). Build-time only. | ~30 MB |
| `packaging/ppa/vendor/electron/electron-v45.7.0-linux-x64.zip` | the Electron runtime, from `~/.cache/electron` | ~119 MB |
| `packaging/ppa/vendor/SHA256SUMS` | checksums of the two files above | |

Rust comes from the Ubuntu archive: `rustc-1.91`/`cargo-1.91` (noble
universe; the workspace needs 1.90). No toolchain is vendored. The build
targets x86_64-unknown-linux-gnu (glibc), not musl as `build-static.sh`
does: the archive has no musl Rust standard library. SQLite is still
compiled in.

**The orig tarball must be byte-identical across every upload of the same
upstream version** (another series, a `-1~ppa2` rebuild): Launchpad
refuses a different file with the same name. `make-source.sh` reuses an
existing `out/teambrew_<ver>.orig.tar.xz` for that reason; keep it until
the next upstream version. `REUSE_ORIG=0` rebuilds it (only for a new
upstream version). The tarball is not bit-reproducible (two runs on the
same commit differ by a few KB), so after the first upload never
regenerate it for that version; if `out/` is lost, download the orig
from the PPA's package page instead.

Rebuild the orig (with `REUSE_ORIG=0`) whenever Cargo.lock,
`ui/package-lock.json`, `desktop/package-lock.json`, the Electron version or
the Node pin changes. Bump `NODE_VERSION` in both `make-source.sh` and
`debian/rules` together.

## 2. Test it like Launchpad (optional, recommended)

A clean Ubuntu 24.04 container with its network removed after the build
dependencies are in. This is how 0.3.0~pre2-1~ppa1 was checked:

```bash
lxc launch ubuntu:24.04 tb-ppa-build
lxc file push out/teambrew_0.3.0~pre2.orig.tar.xz out/teambrew_0.3.0~pre2-1~ppa1.debian.tar.xz \
    out/teambrew_0.3.0~pre2-1~ppa1.dsc tb-ppa-build/build/ --create-dirs
lxc exec tb-ppa-build -- bash -c '
  apt-get update && apt-get install -y build-essential devscripts equivs
  useradd -m builder && chown -R builder /build && cd /build
  su builder -c "dpkg-source -x teambrew_0.3.0~pre2-1~ppa1.dsc src"
  cd src && mk-build-deps -i -r -t "apt-get -y --no-install-recommends" debian/control'
lxc config device add tb-ppa-build eth0 none        # masks the profile's NIC: no network from here
lxc exec tb-ppa-build -- curl -sS -m 10 https://crates.io   # must fail: Could not resolve host
lxc exec tb-ppa-build -- su builder -c 'cd /build/src && dpkg-buildpackage -b -us -uc'
lxc file pull tb-ppa-build/build/teambrew_0.3.0~pre2-1~ppa1_amd64.deb tb-ppa-build/build/teambrew-desktop_0.3.0~pre2-1~ppa1_amd64.deb out/
lxc delete --force tb-ppa-build
```

What that check showed for 0.3.0~pre2-1~ppa1 (2026-12-21): the build
from the `.dsc` passed with no network (UI, `cargo build` with
rustc 1.91.1 from noble-updates, electron-builder `--dir` from the
vendored zip; the Electron fuses match the GitHub .deb), about 10 minutes
on 6 cores. It also passed in a buildd-style chroot like Launchpad's
(`debootstrap --variant=buildd noble`, then only build-essential and
`apt-get build-dep --no-install-recommends ./teambrew_*.dsc`: no git, curl,
unzip or node), with the network masked. In a fresh 24.04 container `apt install ./teambrew_*.deb
./teambrew-desktop_*.deb` worked, `teambrew --version` printed 0.3.0-pre.2,
`teambrew serve --desktop` answered 401 without the launch secret and
served the UI with it, the AppArmor profile loaded, both units stayed
disabled, the app started under Xvfb with the sandbox on and launched
`resources/teambrew`. Upgrading over the GitHub electron-builder .deb
(with `--allow-downgrades`, see Known limits) and purging both packages
were clean too.

## 3. Sign and upload (owner only)

The key is the Dhiva-Labs one (`gpg --list-secret-keys --keyid-format short`):
`11A6EF76` (ed25519) or `AF4D50E6` (rsa4096). It must be on the
Launchpad account that owns `~dhiva-labs`. The `dhiva-apps` stanza in
`~/.dput.cf` already points at `~dhiva-labs/ubuntu/apps/`.

1. Pick the series: edit the top line of `packaging/ppa/debian/changelog`
   from `UNRELEASED` to `noble` (or run `dch -r -D noble` in the tree), and
   regenerate the tree so `out/` has it:

   ```bash
   cd ~/dhiva-labs/crewline-wt/ppa       # the packaging/ppa branch (or main, once merged)
   sed -i '1s/UNRELEASED/noble/' packaging/ppa/debian/changelog
   SKIP_DSC=1 packaging/ppa/make-source.sh   # reuses out/teambrew_0.3.0~pre2.orig.tar.xz
   ```

2. Sign and upload:

   ```bash
   cd ~/dhiva-labs/crewline-wt/ppa/out/teambrew-0.3.0~pre2
   debuild -S -sa -k11A6EF76 -d          # or -kAF4D50E6: whichever key Launchpad has
   dput dhiva-apps ../teambrew_0.3.0~pre2-1~ppa1_source.changes
   ```

   `-S` builds the source package only (Launchpad compiles), `-sa`
   includes the orig tarball (needed on the first upload of an upstream
   version; Launchpad keeps it after that, but `-sa` again does no harm),
   `-d` skips the local build-dependency check (this machine does not have
   `rustc-1.91` and friends installed; the builders do).

3. Launchpad mails the result of the upload and of each build. Watch
   <https://launchpad.net/~dhiva-labs/+archive/ubuntu/apps/+packages>. A
   build takes roughly 20-40 minutes (Rust release build plus the UI and
   Electron steps).

Note on size: the upload is ~245 MB, nearly all of it the orig tarball.
FTP upload with dput is fine; if it times out, retry the same command
(dput skips files already uploaded only with `-f` off; a rerun after a
failed upload is safe).

## 4. More Ubuntu series

Each upload builds for the one series in the top changelog entry. For
another series, add an entry on top with a version that sorts below the
noble one for older series (and reuse the same orig tarball):

```bash
cd ~/dhiva-labs/crewline-wt/ppa/out/teambrew-0.3.0~pre2
dch -b -v 0.3.0~pre2-1~ppa1~jammy1 -D jammy "Build for Ubuntu 22.04."
debuild -S -sd -k11A6EF76 -d        # -sd: the orig is already on Launchpad
dput dhiva-apps ../teambrew_0.3.0~pre2-1~ppa1~jammy1_source.changes
```

Check first that the series still has what `debian/control` asks for:

- `rustc-1.91` / `cargo-1.91` must exist in that series (noble has them;
  jammy has had rustc-1.8x/1.9x backports, check with
  `apt-cache policy rustc-1.91` in a jammy container or on
  <https://packages.ubuntu.com>). If the series has a different 1.9x,
  change both `Build-Depends` and `RUST_VERSION` in `debian/rules`.
- `libgtk-3-0t64 | libgtk-3-0` covers both the 24.04 and the 22.04 names.
- The AppArmor profile uses `abi <abi/4.0>`; on 22.04 it fails to load,
  which is harmless there (22.04 does not restrict user namespaces).
- Interim series (24.10 oracular, 25.04 plucky) reach end of life after
  nine months; Launchpad stops accepting uploads for a series once it is
  obsolete. Current supported series: <https://wiki.ubuntu.com/Releases>.

## 5. How teammates install

```bash
sudo add-apt-repository ppa:dhiva-labs/apps
sudo apt update
sudo apt install teambrew-desktop     # the desktop app (pulls in teambrew)
# or, on a server or the office box:
sudo apt install teambrew
```

Office server on a box (runs as the `teambrew` user, data in
`/var/lib/teambrew-office`):

```bash
sudo -u teambrew teambrew init --lan --data-dir /var/lib/teambrew-office
sudo systemctl enable --now teambrew-office
```

Team server behind a proxy: write `/etc/teambrew/teambrew.env` from
`/usr/share/doc/teambrew/examples/teambrew.env.example`, then
`sudo systemctl enable --now teambrew` (docs/INSTALL-server.md).

## Known limits

- **amd64 only.** The vendored Electron zip and the npm native binaries
  (rolldown, the TypeScript 7 compiler) are x64. arm64 needs the arm64
  Electron zip and an npm cache filled on arm64.
- **Version order against the GitHub .deb.** The electron-builder .deb on
  GitHub Releases is `0.3.0~pre.2`; this package is `0.3.0~pre2-1~ppa1`,
  which dpkg sorts **lower** (`~pre` < `~pre.`). Someone who installed the
  GitHub .deb will not be moved to the PPA build by `apt upgrade` until
  0.3.0 final (or until they `sudo apt install teambrew-desktop` with
  `--allow-downgrades`). To avoid that for this pre-release, use the
  version `0.3.0~pre.2-1~ppa1` instead: change the changelog, then run
  `UPSTREAM=0.3.0~pre.2 REUSE_ORIG=0 packaging/ppa/make-source.sh`.
- **No bundled Google client.** The PPA build has no
  `TEAMBREW_GOOGLE_CLIENT_ID` and no `google-client.json`; Google Calendar
  sign-in needs the client set up as in docs/GOOGLE.md.
- **Tests do not run on the builders.** `dh_auto_test` only checks that
  the binary runs; the Rust and UI test suites run in CI.
