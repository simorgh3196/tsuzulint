# Build time, disk use, and worktree caches

Parallel agents and `git worktree`s each get their own `target/` by default, which
multiplies disk use (four checkouts of this repo measured 11.4 GiB of `target/` dirs on
the maintainer's Mac, on a disk at 92% capacity). Targets are deliberately **not**
shared across worktrees: a shared `CARGO_TARGET_DIR` makes concurrent `cargo`
invocations (CLI builds vs rust-analyzer checks) serialize on the build lock and
re-fingerprint each other's artifacts. Instead, compilation results are shared through
a content-addressed compiler cache, and each worktree keeps a private, disposable
`target/`.

## What is committed

- `.cargo/config.toml` sets `[build] incremental = false`. Incremental artifacts are
  per-target-dir state that no other worktree can reuse, and they disable
  kache/sccache hits. Rebuild-after-touch cost stays trivial at this workspace size.
- `[profile.dev] debug = "line-tables-only"` in `Cargo.toml`. Full debuginfo is the
  largest single contributor to `target/` size; line tables keep panic backtraces
  readable.

Measured on that Mac (cold `cargo build -p tzlint_cli`, no cache wrapper, 11 cores):

| config | wall time | target size |
| --- | --- | --- |
| defaults (incremental, debug = 2) | 13.6 s | 702 MiB |
| incremental off, debug = 0 | 11.5 s | 369 MiB |
| incremental off, line-tables-only (committed) | 11.8 s | 517 MiB |

Single-run numbers; treat the deltas as directional, not precise. Re-measure with
`time cargo build -p tzlint_cli` in a fresh `CARGO_TARGET_DIR` after `cargo clean`.

## Compiler caches (per-machine, not committed)

A committed `rustc-wrapper` would break every machine that lacks the tool, so the
wrapper choice stays in `~/.cargo/config.toml`. Options:

- **kache** (current maintainer setup): content-addressed cache in front of `rustc`,
  with reflink copies on APFS where supported. Requires incremental off (hence the
  committed setting above). Cache lives outside the repo; `cargo clean` in a worktree
  does not invalidate it.
- **sccache**: the portable equivalent; also caches C/C++ compilations. Same
  incremental-off requirement. Prefer sccache when CI and local should share one
  mental model, or when C build scripts matter (this workspace has none that are hot).

```toml
# ~/.cargo/config.toml (example: sccache)
[build]
rustc-wrapper = "sccache"
```

Rollback: remove the wrapper line; cached artifacts are simply ignored. `cargo clean`
only reclaims that worktree's `target/` — an external compiler cache (kache, sccache)
keeps its files after the wrapper is removed and must be reclaimed with the tool's own
procedure (see "Reclaiming disk" below).

## Linkers

- **mold / wild**: Linux-only in practice. A candidate for the Linux CI release jobs
  (verify cross-linking for aarch64 still works there); not applicable on macOS.
- **lld on macOS**: available via Homebrew `llvm`, but measured gains on this class of
  workspace are small next to dep-graph compilation. Not adopted; revisit if link time
  shows up in `--timings` output.

## CI

GitHub Actions already restores `target/` with `Swatinem/rust-cache` (see
`.github/workflows/ci.yml`). The committed `incremental = false` and line-tables-only
dev profile shrink what that cache stores and restores. No CI-specific cache service
change is made here; if CI times regress, compare `cargo build --timings` summaries
before adding sccache to CI.

## Reclaiming disk

`target/` is regenerable. Safe reclaim, cheapest first:

```sh
cargo clean                      # this worktree's target/ only — never the compiler cache
git worktree list                # find stale agent/worktree checkouts
rm -rf <stale-worktree>/target   # or remove the worktree entirely
kache clean --cache              # empty the kache cache (when kache is the wrapper)
rm -rf "${SCCACHE_DIR:-$HOME/.cache/sccache}"  # sccache cache dir (or its platform default)
```

External caches survive both `cargo clean` and removing the `rustc-wrapper` line, so
reclaim them with the tool's own procedure above when they grow.

With a compiler cache warm, the first rebuild after `cargo clean` is mostly file
restores, not recompilation.

## Rollback of the committed changes

Delete `.cargo/config.toml` and the `[profile.dev]` section of `Cargo.toml`, then run
`cargo clean` once so stale fingerprints do not mix profiles.
