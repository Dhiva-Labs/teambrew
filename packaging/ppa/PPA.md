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
cd ~/dhiva-labs/crewline     # a clean checkout of main (the packaging is merged)
export PATH=$HOME/.cargo/bin:$PATH  # cargo
nvm use 24.13.0                     # the Node version debian/rules pins
packaging/ppa/make-source.sh
```

It writes, under `out/` (gitignored):

```
out/teambrew-0.3.0~pre.4/                       the source tree, debian/ included
out/teambrew_0.3.0~pre.4.orig.tar.xz            ~245 MB
out/teambrew_0.3.0~pre.4-1~ppa1.dsc             unsigned, for a local test build
out/teambrew_0.3.0~pre.4-1~ppa1.debian.tar.xz
out/teambrew_0.3.0~pre.4-1~ppa1_source.changes  unsigned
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
upstream version; run `REUSE_ORIG=0 packaging/ppa/make-source.sh` for a new one). The tarball is not bit-reproducible (two runs on the
same commit differ by a few KB), so after the first upload never
regenerate it for that version; if `out/` is lost, download the orig
from the PPA's package page instead.

Rebuild the orig (with `REUSE_ORIG=0`) whenever Cargo.lock,
`ui/package-lock.json`, `desktop/package-lock.json`, the Electron version or
the Node pin changes. Bump `NODE_VERSION` in both `make-source.sh` and
`debian/rules` together.

## 2. Test it like Launchpad (optional, recommended)

A buildd-style noble chroot inside a privileged LXD container with
nesting on, and its network removed after the build dependencies are in.
This is how 0.3.0~pre.4-1~ppa1 was checked:

```bash
lxc launch ubuntu:24.04 tb-ppa-build -c security.privileged=true -c security.nesting=true
lxc exec tb-ppa-build -- bash -c 'apt-get update && apt-get install -y debootstrap &&
  debootstrap --variant=buildd noble /srv/chroot http://archive.ubuntu.com/ubuntu'
# noble main+universe, noble-updates and noble-security in /srv/chroot/etc/apt/sources.list
for f in out/teambrew_0.3.0~pre.4.orig.tar.xz out/teambrew_0.3.0~pre.4-1~ppa1.debian.tar.xz \
         out/teambrew_0.3.0~pre.4-1~ppa1.dsc; do lxc file push $f tb-ppa-build/srv/chroot/build/ --create-dirs; done
lxc exec tb-ppa-build -- bash -c '
  c=/srv/chroot; mount -t proc proc $c/proc; mount --bind /dev $c/dev; mount -t devpts devpts $c/dev/pts
  chroot $c bash -c "apt-get update && apt-get install -y build-essential fakeroot &&
    useradd -m builder && chown -R builder /build && cd /build &&
    su builder -c \"dpkg-source -x teambrew_0.3.0~pre.4-1~ppa1.dsc src\" &&
    apt-get build-dep -y --no-install-recommends ./teambrew_0.3.0~pre.4-1~ppa1.dsc"'
lxc config device add tb-ppa-build eth0 none          # no network from here
lxc exec tb-ppa-build -- chroot /srv/chroot getent hosts crates.io   # must fail
lxc exec tb-ppa-build -- chroot /srv/chroot su builder -c 'cd /build/src && dpkg-buildpackage -b -us -uc'
for p in teambrew teambrew-desktop; do lxc file pull tb-ppa-build/srv/chroot/build/${p}_0.3.0~pre.4-1~ppa1_amd64.deb out/; done
lxc delete --force tb-ppa-build
```

(`/proc` has to be mounted in the chroot: the TypeScript 7 compiler reads
`/proc/self/exe` and panics without it. The container needs
`security.nesting=true` for the mounts. If the container gets no IPv4
address from DHCP, give it one by hand with `ip addr add` and `ip route
add` before the build-dependency step.)

What that check showed for 0.3.0~pre.4-1~ppa1 (2026-12-21): the binary
build from the `.dsc` passed in a buildd-style chroot like Launchpad's
(only build-essential, fakeroot and the build-dependencies: no git, curl,
unzip or node) with the network removed: the UI, `cargo build` with rustc
1.91.1 from noble-updates, electron-builder `--dir` from the vendored zip,
the release build 5 min 14 s on 12 cores. Install checks in fresh 24.04
containers: `apt install ./teambrew_*.deb ./teambrew-desktop_*.deb`
worked, `teambrew --version` printed 0.3.0-pre.4, `teambrew serve
--desktop` (secret as the first stdin line, 64 hex characters) answered
401 without the launch secret and 200 with it (`/healthz` 200), `teambrew
connect claude --status --json` under a temporary HOME listed all five
clients (Claude Desktop, Claude Code, VS Code, VS Code Insiders, VSCodium)
as `not_found` with every path under that HOME and wrote nothing (it needs a
workspace with an owner, so the test sets one up first through `POST
/api/setup` on the running desktop server), and both units stayed
disabled. A plain `apt install` of the two PPA .debs over the GitHub
0.3.0~pre.4 `teambrew-desktop` .deb upgraded it (no `--allow-downgrades`).
The same earlier checks passed for 0.3.0~pre.3-1~ppa1 (AppArmor profile,
office unit after `teambrew init --lan`, the app under Xvfb with the
sandbox on, a clean purge).

## 3. Sign and upload (owner only)

The key is the Dhiva-Labs one (`gpg --list-secret-keys --keyid-format short`):
`11A6EF76` (ed25519) or `AF4D50E6` (rsa4096). It must be on the
Launchpad account that owns `~dhiva-labs`. The `dhiva-apps` stanza in
`~/.dput.cf` already points at `~dhiva-labs/ubuntu/apps/`.

1. The series is the top line of `packaging/ppa/debian/changelog`
   (`noble` for 0.3.0~pre.4-1~ppa1, already set). If you change anything
   in `packaging/ppa/debian/`, regenerate the tree so `out/` has it (this
   reuses the orig tarball):

   ```bash
   cd ~/dhiva-labs/crewline       # a clean checkout of main (the packaging is merged)
   SKIP_DSC=1 packaging/ppa/make-source.sh   # reuses out/teambrew_0.3.0~pre.4.orig.tar.xz
   ```

2. Sign and upload:

   ```bash
   cd ~/dhiva-labs/crewline/out/teambrew-0.3.0~pre.4
   debuild -S -sa -k0D3EFC9C8CE20ADE3CE809AD3D8D857AAF4D50E6 -d   # full fingerprint of AF4D50E6, the key Launchpad has; debsign refuses short IDs
   dput dhiva-apps ../teambrew_0.3.0~pre.4-1~ppa1_source.changes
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
cd ~/dhiva-labs/crewline/out/teambrew-0.3.0~pre.4
dch -b -v 0.3.0~pre.4-1~ppa1~jammy1 -D jammy "Build for Ubuntu 22.04."
debuild -S -sd -k11A6EF76 -d        # -sd: the orig is already on Launchpad
dput dhiva-apps ../teambrew_0.3.0~pre.4-1~ppa1~jammy1_source.changes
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
- **Version order against the GitHub .deb.** The upstream version keeps
  the pre-release dot (`0.3.0-pre.4` becomes `0.3.0~pre.4`, as
  electron-builder writes it), so `0.3.0~pre.4-1~ppa1` sorts just above the
  GitHub .deb `0.3.0~pre.4` and below `0.3.0`: `apt upgrade` moves people
  from the GitHub .deb to the PPA build. Keep it that way for later
  versions (`make-source.sh` does it by default).
- **No bundled Google client.** The PPA build has no
  `TEAMBREW_GOOGLE_CLIENT_ID` and no `google-client.json`; Google Calendar
  sign-in needs the client set up as in docs/GOOGLE.md.
- **Tests do not run on the builders.** `dh_auto_test` only checks that
  the binary runs; the Rust and UI test suites run in CI.
