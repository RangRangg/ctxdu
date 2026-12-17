# Repository instructions

Run `cargo test` and `cargo clippy -- -D warnings` before opening a pull request.
Keep public API errors typed with clear context messages, and never unwrap user input.
Store configuration in environment variables rather than committing credentials to JSON or TOML files.
