# Contributing to Offcord

Thank you for contributing to Offcord!

## Development Rules

1. **No fake networking or placeholder data** in production paths. All network diagnostics, peer lists, and Phoenix Mode system metrics must reflect real state.
2. **No custom cryptography.** Use established crates (`ed25519-dalek`, `x25519-dalek`, `chacha20poly1305`, `hkdf`, `argon2`, `rustls`).
3. **Keep UI independent of networking and storage.** Follow the module boundaries under `src/`.
4. **Never log message contents, private keys, or passwords.**
5. Run checks before opening a PR:
   ```bash
   cargo fmt --check
   cargo clippy --all-targets
   cargo test
   ```

## Submitting Changes

- Open a focused PR with unit or integration tests covering the behavior change.
- Update relevant documentation under `docs/` if protocol frames, CLI flags, or security guarantees change.
