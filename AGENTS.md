# AGENTS.md

- Commit messages follow [Conventional Commits](https://www.conventionalcommits.org/) (`feat:`, `fix:`, `refactor:`…).
- Never use plural names for files or URL routes (`playlist.rs`, not `playlists.rs`).
- Versions follow [semver](https://semver.org/).
- Rust code follows the [Rust style guide](https://doc.rust-lang.org/style-guide/); run `cargo fmt` (default rustfmt settings) before committing.
- The app version lives only in the `VERSION` file (`build.rs` hands it to the code); a release is a tag `v<VERSION>`, which the GitHub workflow builds and publishes.
- Format the Slint files with `slint-lsp format -i ui/*.slint` (`make fmt` does both it and `cargo fmt`).
- The repository never depends on the mozvox-core repository: mozvox-core is an optional library found at run time, and the tests that need its songs read them from `MOZVOX_TEST_ASSETS` (and the library from `MOZVOX_CORE`), or are skipped.
