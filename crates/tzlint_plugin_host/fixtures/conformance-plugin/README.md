# Conformance plugin fixture

First-party Rust guest plugin used by `crates/tzlint_plugin_host/tests/conformance.rs`.
It implements `conformance/no-forbidden-word`, reports each `FIXME` in a `TEXT` node as a
warning with an absolute byte span, and suggests replacing it with `FIXED`.

This crate is excluded from the workspace so it can be built directly for
`wasm32-unknown-unknown` without pulling the workspace's native dependencies into the guest.

## Rebuild the checked-in `.wasm`

From the repository root:

```sh
cargo build \
  --release \
  --target wasm32-unknown-unknown \
  --manifest-path crates/tzlint_plugin_host/fixtures/conformance-plugin/Cargo.toml
cp \
  crates/tzlint_plugin_host/fixtures/conformance-plugin/target/wasm32-unknown-unknown/release/tzlint_conformance_plugin.wasm \
  crates/tzlint_plugin_host/tests/fixtures/conformance_plugin.wasm
```

The integration test loads the fixture with `include_bytes!` so it runs without invoking
`cargo` at test time. If an ABI or rule change intentionally alters the golden request or
response bytes, regenerate the pinned vectors in `tests/conformance.rs` from the test's
failure output after rebuilding the fixture.
