# Post-quantum: what Teambrew protects, and what it doesn't yet

A large quantum computer, if one is ever built, breaks today's public-key
cryptography (RSA, elliptic curves: X25519, ECDSA, Ed25519). It does not
meaningfully break symmetric ciphers and hashes at the sizes Teambrew uses.
Two different risks follow:

- **Recorded now, decrypted later.** Someone records your office network's
  traffic today and decrypts it years later. This needs only a *future*
  quantum computer, so it matters now. The defence is a post-quantum **key
  exchange**.
- **Impersonation.** Someone forges a certificate or a signature to pose as
  your server. This needs a quantum computer *at the time of the attack*.
  The defence is post-quantum **signatures**, which can wait until such
  machines are near, and which the browsers and TLS libraries do not yet
  support for certificates.

## Post-quantum today

| Part | What it uses |
|---|---|
| Office LAN box's TLS listener (`teambrew init --lan`) | TLS 1.3, key exchange **X25519MLKEM768** (hybrid: X25519 + ML-KEM-768, FIPS 203) offered first; X25519, P-256, P-384 for clients without it. rustls 0.23 with the aws-lc-rs provider (`features/lan/pin.rs`, `provider()`). |
| Desktop app ↔ office box: the pinned Rust client (join, claim, hello, reachability) | The same provider: X25519MLKEM768 first. |
| Desktop app windows and browsers ↔ office box | Chromium (Electron, Chrome, Edge) offers X25519MLKEM768 by default and negotiates it with the box. Current Firefox offers it too (not checked here). |
| Passwords | Argon2id (memory-hard hash). |
| Tokens, invite and reset links, the admin key | Random 256-bit values, stored as SHA-256 hashes. |
| Secrets at rest (the TOTP seeds, mail password) | ChaCha20-Poly1305 with a 256-bit key. |
| Two-factor codes | TOTP (HMAC). |

Hashes, HMAC and 256-bit symmetric keys keep a comfortable margin against
quantum attacks (Grover's algorithm at most halves their strength), so they
need no change.

How it was checked (docs/OFFICE-SERVER.md, "Tested"): with
`TEAMBREW_TLS_DEBUG=1` the box logs each connection's key exchange group
(never a key); Chromium under Playwright and the desktop core's pinned
client both showed `X25519MLKEM768`. `openssl s_client -groups
X25519MLKEM768` (OpenSSL 3.5) negotiates it too; `-groups X25519` still
connects.

## Not post-quantum yet

| Part | Today | Why, and the next step |
|---|---|---|
| The team CA and server certificate | ECDSA P-256 signatures | Browsers and rustls's certificate verification take no ML-DSA certificates yet. A forged certificate needs a quantum computer at attack time *and* the pinned CA key's forgery. Next: ML-DSA (or a hybrid) certificates once Chromium and webpki accept them. |
| The instance key's signed hello | Ed25519 | A hybrid Ed25519 + ML-DSA-65 hello, with both required to verify, is the next step. A solid implementation is already in the build: aws-lc-rs 1.19 (pinned in Cargo.lock) has a stable `signature::ML_DSA_65` since 1.18 (RustCrypto's pure-Rust `ml-dsa` is at 0.1, younger). Not done in this change because the hello's format, the instance key file and every saved team's stored key change together; it ships as its own release with a version number in the hello. |
| A server with a domain, behind Caddy or nginx | Whatever the proxy negotiates | Recent Caddy builds (Go 1.24 and later) and nginx built with OpenSSL 3.5 are expected to offer X25519MLKEM768; not checked here: test yours with `openssl s_client -groups X25519MLKEM768`. |
| Outgoing connections (SMTP, Google Calendar, update check) | The ring provider: X25519 | Those servers decide; most offer no post-quantum exchange yet. Moving them to the same provider is a small change once the far ends support it. |
| The Claude connection (claude.ai, MCP over the internet) | Anthropic's and the tunnel's TLS | Outside Teambrew. |

## In short

Traffic between your team's apps and an office server is protected against
being recorded now and decrypted by a future quantum computer. Who your
server *is* still rests on classical signatures, as it does for every
website today; that changes when the signature standards reach browsers.
