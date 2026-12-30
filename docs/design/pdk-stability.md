# PDK stability policy

> Status: shipped (M3). What the core may change without breaking rules.

- `AstCoreV1` is **permanently frozen**; only additive tables are added.
- A new table / interface is a **minor** addition (existing rules unaffected).
- A change to a frozen core would be a **major** bump — avoided by design; governed here.
- Boundaries are `bytecheck`-validated so a version mismatch is an `Err`, not UB.

## Deprecation policy

Minor releases are **additive-only**: new additive tables/interfaces and new `NodeKind`
values appended to the open enum are allowed, while existing frozen records stay
byte-identical. A deprecated interface or export keeps working and emits a deprecation
warning for **at least one minor release cycle** before it is removed in a major version.

## Major-bump criteria

A major bump is required to break a frozen record layout, remove or reorder frozen fields,
change calling-convention signatures (exports, argument/return types, or `u64` packing), or
adopt an `rkyv` upgrade that breaks the golden-byte locks.
