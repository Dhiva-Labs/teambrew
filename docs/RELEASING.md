# Releasing Crewline

Plan: section 9.7. Every binary, package and image comes with a checksum
file, signed with a dedicated release key kept offline, and with GitHub
build attestations. Release notes flag security fixes.

## Once: the release key

The release key is an Ed25519 key. It is separate from the Android and Store
signing keys, and it never touches GitHub, CI or a build machine.

1. On an offline machine (or one you trust, with networking off):

   ```bash
   scripts/release-keygen.sh ~/crewline-release-key
   ```

   It writes `crewline-release.key` (the private key, mode 600),
   `crewline-release.pub.pem` and `crewline-release.pub.hex`, and prints the
   public key as 64 hex characters. It refuses to overwrite an existing key.
2. Back up the folder offline (an encrypted USB drive kept apart from the
   machine; a printed copy of the PEM works too). Lose it and every installed
   copy keeps trusting a key you can no longer use: the next release then has
   to ship a new key in a release signed with nothing it trusts.
3. Put the public half into the program, as a normal commit:

   ```rust
   // crates/core/src/features/release_ops/release_key.rs
   pub const RELEASE_PUBLIC_KEY_HEX: Option<&str> = Some("<the 64 hex characters>");
   ```

   Until this is set, builds have no key and the update check stays off. A
   test fails if it is ever the development key
   (`crates/core/tests/data/release-dev/`, whose private half is public).
4. Commit `crewline-release.pub.pem` as `packaging/release/crewline-release.pub.pem`
   and link it from docs/SECURITY.md, so people can check downloads.

## Each release

1. **Version.** Set `version` in the root `Cargo.toml` (and
   `desktop/package.json`, `packaging/snap/snapcraft.yaml`), and the release
   notes. Mark security fixes in the notes.
2. **Fixture.** When the schema changed, write this release's database
   fixture: `cargo test -p crewline-core --test fixtures -- --ignored`, and
   commit `tests/fixtures/schema<N>.db`. CI upgrades every fixture there
   (`crates/core/tests/release-ops_migrate_check.rs`).
3. **Tag.** `git tag -s v1.2.3 && git push origin v1.2.3`. The release
   workflow (`.github/workflows/release.yml`) builds the static binaries and
   the desktop `.deb` on x86_64 and arm64 as release builds
   (`CREWLINE_CHANNEL=release`), writes `SHA256SUMS`, attests every file, and
   makes a **draft** release.
4. **Sign, offline.** Download the draft's files into a folder on the
   offline machine and run:

   ```bash
   scripts/release-checksums.sh ./v1.2.3 --key ~/crewline-release-key/crewline-release.key \
       --version 1.2.3 [--security]
   ```

   It rewrites `SHA256SUMS` from the files themselves (compare it with the
   draft's), signs it into `SHA256SUMS.sig`, and writes
   `crewline-release.json`, the update check's file: the version, the time,
   the notes' address and the security flag, signed. `--security` makes
   every install's notice say the release fixes a security problem. The
   time it signs is the offline machine's clock (`date -u`), and installs
   refuse a file signed earlier than one they have already seen, so check
   that clock first: a file signed with a time before the previous
   release's is refused everywhere until it is signed again with the right
   time (or pass `--published-at`).
5. **Check.** On any machine, with the public key:

   ```bash
   openssl pkeyutl -verify -pubin -inkey crewline-release.pub.pem -rawin -in SHA256SUMS -sigfile SHA256SUMS.sig
   crewline update-check --verify-file crewline-release.json --public-key <hex>
   ```

6. **Publish.** Upload `SHA256SUMS` (if it changed), `SHA256SUMS.sig` and
   `crewline-release.json` to the draft, and publish it. From that moment the
   update check on every server and GitHub `.deb` sees it within a day:
   GitHub's `releases/latest/download/crewline-release.json` follows the
   newest published release.
7. **The other channels.** Docker image with its attestation *(server
   slice)*, the PPA, the snap (`cd packaging && snapcraft pack`, then
   `snapcraft upload --release=stable`), the Microsoft Store (M5).

A pre-release (`1.3.0-rc.1`) is published as a GitHub pre-release, which
`releases/latest` skips, so installs are not told about it.

## Withdrawing a release

Delete (or unpublish) the bad release, then sign and publish the fix as
usual, even with a lower version (withdraw 1.4.0, ship 1.3.3). Installs
order release files by their signed time (`--published-at`, default now),
not by version, so the later file is accepted, and an older file played
back is still refused. Never pass a `--published-at` earlier than the
newest file already published.

## If the key leaks

Make a new key, put its public half in the next release (step 3 of "Once"),
sign that release with the new key, and say so in the notes. Installs trust
the new key once they update, and forget what files under the old key said.
Until then, whoever holds the old key (and can serve a file in place of
GitHub's) could:

- show a false "update available" notice. It links only to this project's
  releases on GitHub (`notes_url_ok` in `update.rs`: plain path segments
  under `https://github.com/Dhiva-Labs/crewline/releases`), so it cannot
  send anyone elsewhere, and nothing is ever installed by the check;
- hold back notices of real releases signed before their forged file. A
  file's time counts at most a day past the check that saw it, so the next
  release published after that is shown again.

Downloads stay checkable with the new key and the attestations.

## Not done yet

- Signed git tags and a signed PPA source package need their own keys
  (GPG); they are not this key.
- The Docker image's attestation is the server slice's
  (`push-to-registry: true` where the image is pushed).
