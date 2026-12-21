# Teambrew release plan

State on 2026-12-21:
- The repo `Dhiva-Labs/crewline` is **private**, and no licence is chosen (plan D10).
- `v0.1.0-pre.1` is published as a private GitHub pre-release.
- `0.3.0-pre.1` is being built: charts, roles, two-way Calendar, the Claude plugin and the Help centre.

## What blocks a public release (owner decisions)

1. **Licence:** pick one (plan section 15). Until then, everything stays private.
2. **Name:** "Teambrew" is a working name. Clear it before the stores (trademark search, store availability, the domain).
3. **Privacy page:** paste `docs/PRIVACY-teambrew.md` into `https://dhivalabs.com/privacy`. Google needs this before the consent screen is widely used.
4. **Relay safeguard:** choose an interstitial, an allowlist or accepting the risk (`docs/GOOGLE.md`) before deploying `auth.dhivalabs.com`.

## Release channels, in order

| # | Channel | What ships | Needs | Who |
|---|---|---|---|---|
| 1 | GitHub pre-release (private) | `.deb`, static `teambrew` binary, `.mcpb`, `SHA256SUMS` | Nothing new | Claude, now (0.3.0-pre.1) |
| 2 | CloudDrop archive | the `.deb` (and `.mcpb`) under `Builds/Teambrew/Linux/` | Nothing new | Claude, with each release |
| 3 | Docker image on GHCR (private package) | `ghcr.io/dhiva-labs/teambrew:<version>`, multi-arch | `gh auth` with `write:packages` | Claude, once asked |
| 4 | Team server on the owner's VPS | Compose behind JobLedger's nginx (`docker/compose.proxy.yaml`) | VPS access and a DNS name, e.g. `crew.dhivalabs.com` | Owner gives access; Claude deploys |
| 5 | Google relay at `auth.dhivalabs.com` | `teambrew google-relay` with systemd and Caddy | Item 4 of the blockers, DNS, the web client file | Claude deploys after the decision |
| 6 | Public GitHub repo and releases | Same assets, signed checksums, attestations (CI) | Licence and name | Owner flips visibility; Claude runs the release |
| 7 | Snap Store (`teambrew`) | Strict snap (`packaging/snap/snapcraft.yaml`) | snapcraft login, name registration | Owner logs in; Claude builds and uploads |
| 8 | Launchpad PPA (`~dhiva-labs/apps`) | Source package for Ubuntu | GPG key and Launchpad login (the owner's) | Owner signs; Claude prepares |
| 9 | Microsoft Store | MSIX/appx from the Windows box | Partner Center, the Windows machine | Owner |
| 10 | Claude Code plugin marketplace | Public repo `Dhiva-Labs/claude-plugins` with the `teambrew` plugin and skills | Licence; the repo made public | Owner makes the repo; Claude fills it |
| 11 | Claude Desktop extension | `teambrew-<version>.mcpb` on the GitHub release, and the in-app "Install in Claude Desktop" button | Ships with #1 and #6 | Claude |
| 12 | Claude connector (custom connector) | `https://<server>/mcp` with OAuth sign-in | A public HTTPS team server (#4) | Works as soon as #4 is live |
| 13 | Anthropic connector directory and plugin directory | Listing submissions (`docs/CONNECTOR-SUBMISSION.md`, `PLAN-claude-plugin.md` section 8) | #4, #6, #10, the privacy page and the support contact | Owner submits |
| 14 | Google brand verification | Logo on the consent screen | Logo, privacy page | Owner submits in Google Cloud |
| 15 | 1.0 | Tag after the outside security review and a week of real team use | Everything above | Owner decides |

## Every release (checklist)

1. Version bump: workspace `Cargo.toml`, `desktop/package.json` and the artifact name in `packaging/electron-builder.yml`.
2. Run the full checks: fmt, clippy, `cargo test --workspace`, ui tsc and build, Playwright in Chromium and Firefox (WebKit needs `libavif16` and `libmanette-0.2-0`), and desktop `npm test`.
3. Build with the Google desktop client embedded: `TEAMBREW_GOOGLE_CLIENT_JSON=~/.config/crewline-release/google-desktop-client.json ./scripts/build-static.sh`, then `cd desktop && npm run dist`, then `scripts/build-mcpb.sh`. Never commit or print the client file.
4. Smoke-test the `.deb`: unpack it with `dpkg-deb -x` and run it on a private Xvfb with a temp data folder.
5. Write `SHA256SUMS`, tag `vX.Y.Z-pre.N`, run `gh release create --prerelease` with the notes and assets, and check that no attribution lines are in the notes.
6. CloudDrop:
   - copy to `~/CloudDrop/Builds/Teambrew/Linux/` and add a row to `MANIFEST.tsv`
   - wait until Waiting 0 and Failed 0
   - run `clouddrop free ~/CloudDrop/Builds/Teambrew/`
7. Update `docs/STATUS-1.0.md`, and list the owner-only steps as plain commands.
