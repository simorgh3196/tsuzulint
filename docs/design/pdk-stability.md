# PDK stability policy

> Status: shipped (M3). What the core may change without breaking rules.

- `AstCoreV1` is **permanently frozen**; only additive tables are added.
- **Symmetric `"TZLD"` interface directory:** every boundary payload (`tzlint_meta`
  output, `tzlint_lint` input, and `tzlint_lint` output) uses the fixed-layout directory.
  Additive request tables (for example a future `lint-context`) and additive response
  side-tables (for example a future `meta-ext` or `diag-ext`) are therefore **minor**
  additions under `ABI_VERSION = 1`, not ABI breaks: older guests ignore unknown additive
  request entries and older hosts ignore unknown additive response entries.
- **Interface version checks:** directory payload readers check `major` only, so an older
  reader accepts a newer minor payload. Host `requires_interfaces` validation is stricter:
  it requires `major == supported_major` and `minor <= supported_minor`, rejecting a plugin
  that requires a newer minor interface version than the host supports.
- A new table / interface is a **minor** addition (existing rules unaffected).
- A change to a frozen core would be a **major** bump — avoided by design; governed here.
- Boundaries are `bytecheck`-validated so a version mismatch is an `Err`, not UB.

## Deprecation policy

Minor releases are **additive-only**: new additive tables/interfaces (request tables or
response side-tables) and new `NodeKind` values appended to the open enum are allowed,
while existing frozen records stay byte-identical. A deprecated interface or export keeps
working and emits a deprecation warning for **at least one minor release cycle** before it
is removed in a major version.

## Major-bump criteria

A major bump is required to break a frozen record layout, remove or reorder frozen fields,
change calling-convention signatures (exports, argument/return types, or `u64` packing), or
adopt an `rkyv` upgrade that breaks the golden-byte locks.
