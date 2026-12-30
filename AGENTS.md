# AGENTS.md

Rules for working in this repo:

- **Test after every change:** Run `cargo test --workspace` and confirm it passes before finishing.
- **Navigate with `graphify`:** Update and use `graphify` to explore and navigate the codebase.
- **Keep `target/` under 15 GB:** Check `target/` size periodically and run `cargo clean` if it exceeds 15 GB.
- **Bump version after changes:** Update `version` under `[workspace.package]` in `Cargo.toml` after making changes.
- **Gitignore task-only files:** Whenever any file or document is created just for a task, add it to `.gitignore`.
- **Commit scheme:** Follow conventional purpose prefixes: `fix`, `feat`, `docs`, `chore`.
- **Install Android APK after rebuild:** After rebuilding the Android app, always install it through `adb`.
- **Open Windows app after rebuild:** After rebuilding the Windows app, always open it.