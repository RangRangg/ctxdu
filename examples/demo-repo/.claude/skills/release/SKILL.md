---
name: release-checklist
description: Steps to verify and tag a new versioned release
---
1. Update the version in Cargo.toml and document user-visible changes in CHANGELOG.md.
2. Run `cargo test --locked` and `cargo build --release`.
3. Create an annotated git tag matching `vX.Y.Z` and push the tag after CI passes.
