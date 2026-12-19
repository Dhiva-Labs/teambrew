# Development release key: for tests only

A throwaway Ed25519 key pair made with `scripts/release-keygen.sh`, so the
tests can sign release files and check `scripts/release-checksums.sh`
against the Rust verifier. Its private half is published right here, so it
proves nothing: no build ever trusts it. `release_key.rs` holds the real
key's public half once the owner makes it (docs/RELEASING.md), and a test
checks that it is never this one.

- `release-dev.key`: the private key (PEM, PKCS#8), for `openssl pkeyutl`
- `release-dev.seed.hex`: the same private key as its 32-byte seed, for `ring`
- `release-dev.pub.pem`, `release-dev.pub.hex`: the public key
