# Vendored nsh skills

Copied unmodified from <https://github.com/longbridge/nsh/tree/c1df2c52ecc7d85f9e2091a740fd9ed4250e40ef/skills>
at `main`'s commit `c1df2c52ecc7d85f9e2091a740fd9ed4250e40ef` (2026-12-01), the revision
the workspace `Cargo.toml` pins:

- `nsh-design-guides`: the Design Guides, for any change to a screen, layout, spacing,
  color, component, interaction state or interface copy.
- `nsh`: the Coding Guides, Rust components, reactivity and testing.

catmail-gui is a Rust app that uses nsh as a library, with a `main` of its own that calls
`run_app` (`src/shell/`): it has no `nsh.json` and isn't built with the `nsh` CLI, so the
parts of `nsh` about TSX, `nsh init`, packaging and updates don't apply.

Copyright 2026 Longbridge, licensed under the Apache License 2.0
([LICENSE-APACHE](LICENSE-APACHE)).

To update, replace both directories with the upstream versions at the release (or
commit) the workspace uses, and record its tag and commit here.
