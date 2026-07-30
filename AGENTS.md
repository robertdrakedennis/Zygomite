# AGENTS.md

- Build with `cargo build --release`.
- Main entrypoint: `src/cli.rs`.
- Always pass explicit build, subbuild, cache, and data paths.
- Keep command behavior deterministic and file-oriented.
- Treat the 910 client and 910 cache as revision truth. Donor data is input to validate, not authority.
- Keep stdout for declared output and stderr for concise progress.
- Do not cosign commits; use the global Git identity.
