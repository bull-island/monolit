# backend

HTTP API for stock items.

- Depends on `shared-lib` through a git revision pin in `Cargo.toml`.
- `cargo run --bin gen-openapi > openapi.json` regenerates the OpenAPI spec.
  `frontend` and `py-client` each commit a copy of that file.
