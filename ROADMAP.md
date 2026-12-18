# Figma Rust MCP roadmap

Current release: **v10.4.1**. See the [changelog](CHANGELOG.md) for shipped
changes and the [README](README.md) for current tools and setup.

## Next to validate

- [ ] **Design-to-code coverage.** Add representative frames for image fills,
  mixed text, variable modes and custom fonts. Check layer coverage separately
  from rendered styles and compare the generated page with Figma for cases the
  fixture cannot score.
- [ ] **Large-file performance.** Recheck the
  [synthetic index benchmark](scripts/bench-index.md) on representative files
  and on two tabs before changing the caching or locking model.
- [ ] **Code-to-Figma preview.** Explore drawing a temporary preview frame
  without changing the source design.
- [ ] **Multi-file design systems.** Explore how to review and synchronize
  shared components and variable collections across open files.

## Release policy

- Patch: compatible fixes.
- Minor: additive capabilities or response fields.
- Major: breaking tool, parameter or response changes, noted in the changelog.

The installed `figma-rust-mcp --upgrade` command stays on the installed major
version. A new major requires an explicit install (for example,
`npm install -g figma-rust-mcp@latest`).
