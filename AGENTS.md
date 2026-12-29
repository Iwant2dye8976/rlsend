# AGENTS.md

Rules for working in this repo:

- **Test after every change:** Run `cargo test --workspace` and confirm it passes before finishing.
- **Navigate with `graphify`:** Update and use `graphify` to explore and navigate the codebase.
- **Keep `target/` under 15 GB:** Check `target/` size periodically and run `cargo clean` if it exceeds 15 GB.
- **Bump version after changes:** Update `version` under `[workspace.package]` in `Cargo.toml` after making changes.
