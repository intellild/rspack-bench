# BuildInfo extras sync: release benchmark

Benchmarks Rspack `BuildInfo.extras` Rust↔JS synchronization across **10,000 JavaScript modules** (binary import tree, every module containing a `#!/usr/bin/env node` hashbang and `'use client'` directive processed by `experiments.RslibPlugin`).

## Tested implementations

| Run | Version | Branch / Revision | Core design |
| --- | --- | --- | --- |
| Main vs final Proxy | `main` | `main` @ `8747739bfe` | `serde_json::Map` + N-API `shared_properties.rs` + `ModuleHandle.build_info_ref` caching + full-scan commit; **does not sync subsequent Rust extras to already-cached JS wrappers**. |
| Main vs final Proxy | `proxy` | `perf/build-info-extras-proxy` @ `dbc826e968` | Stacked 3-PR refactor: versioned `Extras` (`IndexAtomMap`), JS-side symbol accessors & `#buildInfo` caching, reusable `ExtrasSyncState` + shared-handler JS `Proxy` with per-key lazy sync (`buildInfoSyncExtraKey`), `ackOnly` writes, and compact `string \| Set<string>` incremental commit (`buildInfoCommitExtras`). |
| Initial 3-design prototypes | `extras` | `fix/sync-build-info-extras` @ `e775c90242` | `AtomMap` + per-key versions; eager incremental sync on `module_get_build_info` / `to_jsobject`; full-scan commit. |
| Initial 3-design prototypes | `simple` | `fix/sync-build-info-extras-simple` @ `19a81fbf89` | `serde_json::Map` + global `AtomicU32` version; full `define_properties` resync on version change; full-scan commit. |
| Initial 3-design prototypes | `proxy` (prototype) | `fix/sync-build-info-extras-proxy` @ `849566a617` | Initial Proxy prototype using full delta sync on reads and `Set<string>` dirty tracking. |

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

## Key results & conclusions (`perf/build-info-extras-proxy` vs `main`)

5-round medians on 10,000 modules (release build, 8 threads, fresh serial processes, byte-identical output bundles across all 6 scenarios; native binary size `53,614,224 B` → `53,622,288 B`, `+7.9 KiB` / `+0.015%`).

> **Note (`*`)**: On `main`, once `module.buildInfo` is cached early in `buildModule` or a loader, subsequent Rust `extras` (`hashbang`, `react_directives`) are never synced (`0/10,000` synced in `early-cache-sync` & `loader-*`; `300k/400k` reads in `heavy-reads`). `proxy` passes `10,000/10,000` strict sync assertions in every scenario.

| Scenario | `main` ms | `proxy` ms | Time Δ | `main` → `proxy` Peak RSS (MiB) | `main` → `proxy` Retained Heap Δ (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | 1198.1 | 1214.5 | +1.36% (+16.4 ms) | 303.6 → 304.9 (+0.43%) | 4.47 → 4.54 (+0.08) |
| `early-cache-sync` | 1365.5* | 1576.8 | +15.48% (+211.3 ms) | 316.2 → 324.8 (+2.71%) | 6.39* → 10.97 (+4.58) |
| `heavy-reads` | 830.8* | 1522.9 | +83.31% (+692.1 ms) | 316.0 → 338.6 (+7.16%) | 6.25* → 10.84 (+4.59) |
| `hook-churn-unread` | 1365.8 | **1236.8** | **-9.44% (-129.0 ms)** | 309.7 → 309.8 (+0.02%) | 5.86 → 6.49 (+0.62) |
| `loader-commit-readonly` | 3866.2* | 4281.3 | +10.74% (+415.1 ms) | 556.4 → **556.0** (-0.07%) | 9.26* → 11.05 (+1.79) |
| `loader-commit-partial` | 4529.5* | **4328.2** | **-4.44% (-201.3 ms)** | 557.8 → **556.6** (-0.21%) | 9.29* → 11.02 (+1.73) |

### Conclusions

1. **Zero unused overhead & faster than `main` on unread-hook and partial-loader workloads**:
   - `control` (no `buildInfo` access) is flat in time, RSS, and retained heap (`+0.08 MiB` for `#buildInfo` slot across 10k modules).
   - `hook-churn-unread` is **9.44% faster (-129 ms)** with flat RSS because moving the 6 symbol descriptors and `#buildInfo` cache to JS eliminates per-module N-API `define_properties` / weak-ref overhead and skips unread extras sync.
   - `loader-commit-partial` is **4.44% faster (-201 ms)** with flat RSS even while syncing `react_directives` on all 10k modules, thanks to incremental dirty-key commit replacing full-object scanning.
2. **Compact `string | Set<string>` dirty tracking saves ~2.0 MiB in loader pipelines**:
   - Compared to the initial Proxy prototype (`849566a617`, `13.07 MiB`), loader retained heap drops **-2.02 MiB (-15.5%)** to `11.05 / 11.02 MiB` with **zero extra `Set` allocations** (`882 → 883`).
   - Out of `loader-commit-readonly`'s `+1.78 MiB` V8 heap delta vs `main`, `0.85 MiB` is the synced `react_directives` payload (`main` misses it), leaving only **`~0.89 MiB` / 10k modules (~93 B/module)** of Proxy + `WeakMap` infrastructure overhead.
3. **Known trade-offs & follow-up opportunities**:
   - **High-frequency custom property reads (`heavy-reads`, +83.3%)**: per-key `buildInfoSyncExtraKey` improved read time by `-9.2%` vs the initial prototype (`1676.9 → 1522.9 ms`), but each custom read still crosses N-API for a version check; a JS-readable shared compilation extras epoch could skip >99% of unchanged N-API crossings in a follow-up.
   - **Multi-key dirty retention when `cache: false` (`early-cache-sync`)**: out of `+4.59 MiB` vs `main`, `1.46 MiB` is synced `hashbang` + `react_directives` data and `~2.72 MiB` is dirty `Set`s never flushed because `commit` does not run when `cache: false`; gating dirty tracking on cache-enabled builds or avoiding `new Set([a, b])` tight capacity can reclaim that heap.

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
