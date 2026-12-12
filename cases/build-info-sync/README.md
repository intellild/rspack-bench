# BuildInfo extras sync: release benchmark

Compares three Rspack implementations for synchronizing `BuildInfo.extras` between Rust and cached JavaScript wrappers across **10,000 JavaScript modules** (binary import tree, every module containing a `#!/usr/bin/env node` hashbang and `'use client'` directive processed by `experiments.RslibPlugin`):

| Version | Branch | Core design |
| --- | --- | --- |
| `extras` | `fix/sync-build-info-extras` | `AtomMap<BuildInfoExtraEntry>` with global + per-key versions; `KnownBuildInfo` stores `synced_extras_version` + `synced_extras: AtomMap<u32>`; incremental Rust→JS sync on `module_get_build_info` and `module_bridge::to_jsobject` (`has_ptr`); full-scan `commitCustomFieldsToRust`. |
| `simple` | `fix/sync-build-info-extras-simple` | `serde_json::Map<String, Value>` with global `AtomicU32` version; `ModuleHandle` stores `CachedBuildInfo { WeakRef, synced_extras_version, synced_extra_keys }`; full Rust→JS resync on `module_get_build_info` and `to_jsobject` (`has_cached_build_info`); full-scan `commitCustomFieldsToRust`. |
| `proxy` | `fix/sync-build-info-extras-proxy` | Based on `fix/sync-build-info-extras` (+ global `AtomicU32` version and `BuildInfoExtras::apply_changes`); wraps `KnownBuildInfo` in a shared-handler JS `Proxy` with lazy `WeakMap` dirty-key tracking, incremental JS→Rust commit, and on-demand Rust→JS sync inside Proxy traps (removes `build_info_ref` from `ModuleHandle` and removes sync checks from `to_jsobject`). |

## Scenarios (10,000 modules each)

| Scenario | Description | Primary signal |
| --- | --- | --- |
| `control` | `RslibPlugin` parses all 10,000 modules (`hashbang` + `react_directives`); `buildModule`, `succeedModule`, `finishMake` only read `module.resource` (never `module.buildInfo`). | Rust-only `BuildInfoExtras`, `ModuleHandle`, and `Module` baseline overhead. |
| `early-cache-sync` | `buildModule` caches `module.buildInfo` and writes 2 JS fields before Rust parses; `succeedModule` and `finishMake` read Rust-synced `hashbang`/`react_directives` and JS fields. | Typical real-world sync workflow (time, RSS, retained V8 heap + V8 heap snapshot). |
| `heavy-reads` | `buildModule` caches `buildInfo` and sets 6 custom keys; `finishMake` performs 5 passes × 8 custom property reads (400,000 reads) + 10,000 `Object.keys(info)`. | Worst-case Proxy trap overhead vs direct V8 property access. |
| `hook-churn-unread` | `buildModule` caches `module.buildInfo`; later `succeedModule`, `finishModules`, and `finishMake` hooks touch `module.resource` without ever reading `buildInfo`. | Eager `to_jsobject` sync (`extras` / `simple`) vs Proxy's lazy on-demand sync. |
| `loader-commit-readonly` | `cache: true`, mixed chain `[read-only-loader, builtin:swc-loader, seed-loader]`. `seed-loader` writes 8 custom fields (including nested objects/arrays); `read-only-loader` only reads primitives. | Incremental vs full resync under `RslibPlugin` + JS→Rust commit path. |
| `loader-commit-partial` | Same mixed chain with `cache: true`, but the second JS loader updates 1 of the 8 custom fields (`f0 = 'updated'`). | Incremental dirty-key commit vs full-object scan + full vs incremental resync. |

## Reproduce (Linux, Node 24)

In each checkout (or sequentially across the three branches), build matching JS and **release** native artifacts using the project-default release profile (`opt-level = 3`, fat LTO, `codegen-units = 1`, `build-std`):

```sh
pnpm install --frozen-lockfile
CARGO_BUILD_JOBS=16 RUST_TARGET=x86_64-unknown-linux-gnu pnpm run build:binding:release
pnpm run build:js
```

Snapshot each branch and generate the 10,000-module fixture:

```sh
node cases/build-info-sync/prepare.mjs \
  --output results/build-info-sync-release --modules 10000 --source-bytes 64 \
  --snapshot extras /path/to/extras-checkout /path/to/extras/rspack.linux-x64-gnu.node \
  --snapshot simple /path/to/simple-checkout /path/to/simple/rspack.linux-x64-gnu.node \
  --snapshot proxy  /path/to/proxy-checkout  /path/to/proxy/rspack.linux-x64-gnu.node
```

Run the 5-round release matrix (8 threads, fresh serial processes with rotating scenario and version order, plus excluded audit and V8 heap snapshot passes):

```sh
node cases/build-info-sync/matrix.mjs results/build-info-sync-release --rounds 5 --threads 8
python3 cases/build-info-sync/analyze-heap.py \
  results/build-info-sync-release/results/heaps \
  --scenario early-cache-sync \
  --output results/build-info-sync-release/results/heap-analysis.json
```

## Recorded release runs

### 1. Final stacked PR (`perf/build-info-extras-proxy`) vs `main`

- [Full report, 5-round samples, heap analysis, and conclusions](results/release-20261212-main-vs-proxy/report.md)
- [Summary JSON](results/release-20261212-main-vs-proxy/summary.json) · [Metadata & artifact hashes](results/release-20261212-main-vs-proxy/metadata.json) · [V8 heap analysis (`early-cache-sync`)](results/release-20261212-main-vs-proxy/heap-analysis.json) · [V8 heap analysis (`loader-commit-readonly`)](results/release-20261212-main-vs-proxy/heap-analysis-loader.json) · [Raw per-run JSONs](results/release-20261212-main-vs-proxy/raw)

Reproduce `main` vs `proxy` comparison (`--allow-stale-versions main` records `main`'s unsynced counts while enforcing strict 10,000/10,000 checks on `proxy`):

```sh
node cases/build-info-sync/matrix.mjs results/build-info-sync-main-vs-proxy \
  --versions main,proxy --allow-stale-versions main --rounds 5 --threads 8 \
  --heap-snapshot-scenarios early-cache-sync,loader-commit-readonly
```

### 2. Initial 3-design prototype comparison (`extras` vs `simple` vs prototype `proxy`)

- [Full report, 5-round samples, heap analysis, and conclusions](results/release-20261212/report.md)
- [Summary JSON](results/release-20261212/summary.json) · [Metadata & artifact hashes](results/release-20261212/metadata.json) · [V8 heap analysis (`early-cache-sync`)](results/release-20261212/heap-analysis.json) · [V8 heap analysis (`loader-commit-readonly`)](results/release-20261212/heap-analysis-loader.json) · [Raw per-run JSONs](results/release-20261212/raw)
