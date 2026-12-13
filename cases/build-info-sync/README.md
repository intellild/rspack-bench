# BuildInfo extras sync: release benchmark

Benchmarks Rspack `BuildInfo.extras` Rust↔JS synchronization across **10,000 JavaScript modules** (binary import tree, every module containing a `#!/usr/bin/env node` hashbang and `'use client'` directive processed by `experiments.RslibPlugin`).

## Tested implementations

| Run | Version | Branch / Revision | Core design |
| --- | --- | --- | --- |
| Main vs final PR 3 vs simd-json | `main` | `main` @ `8747739bfe` | `serde_json::Map` + N-API `shared_properties.rs` + `ModuleHandle.build_info_ref` caching + full-scan commit; **does not sync subsequent Rust extras to already-cached JS wrappers**. |
| Main vs final PR 3 vs simd-json | `proxy-opt-v3` (PR 3 final) | `perf/build-info-extras-proxy` @ `30eb504286` (snapshot `b2f7da969b`) | Stacked 3-PR refactor preserving `serde_json::Value` semantics: `IndexAtomMap` versioned `Extras`, JS symbol accessors & `#buildInfo` cache, shared `ProxyHandler`s (`syncOnlyHandler` when `cache: false`), microtask-cached global epoch skipping, single-hop `JsBuildInfoInit`, small-store batch sync (`<= 16`), direct property traps, optional-field `JsExtrasDelta`, and `string \| string[] \| Set<string>` incremental commit. |
| Main vs final PR 3 vs simd-json | `simd-json` (experimental) | `perf/build-info-extras-simd-json` @ `2f4d90f743` | On top of PR 3: stores native extras as `simd_json::OwnedValue`, JS-committed extras as `ExtraValue::Json(Box<str>)`, and transfers update-only batches as a single JSON object string parsed via V8 `JSON.parse`. |
| Main vs initial PR 3 | `proxy` | `perf/build-info-extras-proxy` @ `dbc826e968` | Earlier PR 3 snapshot before epoch skipping, `syncOnlyHandler`, small-store batching, direct traps, and `JsExtrasDelta` allocation reductions. |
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

## Key results & conclusions (Final PR 3 & `simd-json` vs `main`)

5-round medians on 10,000 modules (release build, 8 threads, fresh serial processes, byte-identical output bundles across all 6 scenarios).

> **Note (`*`)**: On `main`, once `module.buildInfo` is cached early in `buildModule` or a loader, subsequent Rust `extras` (`hashbang`, `react_directives`) are never synced (`0/10,000` synced in `early-cache-sync` & `loader-*`; `300k/400k` reads in `heavy-reads`). Both final PR 3 (`proxy-opt-v3`) and `simd-json` pass `10,000/10,000` strict sync assertions in every scenario.

| Scenario | `main` ms | PR 3 (`proxy-opt-v3`) ms (vs `main`) | `simd-json` ms (vs PR 3) | Peak RSS `main` → PR 3 → `simd-json` (MiB) | Retained Heap Δ `main` → PR 3 → `simd-json` (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | 1296.0 | 1357.1 (+4.7%) | 1329.7 (-2.0%) | 304.3 → 307.8 → **303.5** | 4.47 → 4.55 → 4.55 |
| `early-cache-sync`* | 1520.9* | 1710.9 (+12.5%) | **1562.4 (-8.7%)** | 315.5* → 317.9 → **312.6** | 6.38* → 8.78 → 8.77 |
| `heavy-reads`* | 888.3* | **1166.5 (+31.3%)** | 1198.2 (+2.7%) | 323.0* → 326.3 → **321.1** | 6.25* → 8.65 → 8.66 |
| `hook-churn-unread` | 1407.6 | 1427.4 (+1.4%) | **1409.1 (-1.3%)** | 312.6 → 313.6 → **307.3** | 5.87 → 6.50 → 6.49 |
| `loader-commit-readonly`* | 4025.7* | 4123.3 (+2.4%) | **4061.1 (-1.5%)** | 554.3* → 559.7 → **554.1** | 9.26* → 11.96 → 11.93 |
| `loader-commit-partial`* | 4465.1* | 4580.8 (+2.6%) | **4308.7 (-5.9%)** | 554.1* → 561.2 → **548.8** | 9.29* → 11.95 → 11.93 |

### Conclusions

1. **Final PR 3 (`30eb504286`, strict `serde_json::Value` compatibility) slashes initial Proxy read & heap overhead**:
   - Compared to initial PR 3 (`dbc826e968`), `heavy-reads` time delta vs `main` drops from `+83.3%` to **`+31.3%`**, `early-cache-sync` retained V8 heap drops **`-2.19 MiB` (`10.97 → 8.78 MiB`)** with **zero per-module `Set` allocations** (`10,883 → 883`), sampled peak V8 heap drops **`-6.85 MiB` (`29.71 → 22.86 MiB`)**, and Peak RSS is within `+0.3% ~ +1.3%` of `main` across all 6 scenarios.
   - Excluding the `+1.46 MiB` of synced `hashbang` + `react_directives` payload missing on `main`, net Proxy + WeakMap + `#buildInfo` V8 heap overhead is only **`~0.89 MiB` / 10k modules (~93 B/module)** in `early-cache-sync` and **`~1.14 MiB` (~120 B/module)** in `loader-commit-partial`.
2. **Experimental `simd-json` + JS JSON string (`2f4d90f743`) lowers Peak RSS below both PR 3 and `main` in every scenario**:
   - Cuts Peak RSS by **`-4.3 ~ -12.4 MiB`** vs PR 3 across all 6 scenarios, reduces `early-cache-sync` build time by **`-8.7%`** (`+2.7%` vs unsynced `main`), cuts `loader-commit-partial` build time by **`-5.9%`** vs PR 3 (**`-3.5%` faster than `main`**), and reduces initial Rust→JS sync (`pass1RustKeysMs`) by **`-19.8%`** (`94.31 → 75.64 ms`).
   - Kept on a separate experimental branch because `JSON.stringify` introduces subtle edge-case differences vs `unknown_to_json_value` (`toJSON()`, nested `NaN`, prototype-chain properties, circular refs).

## Recorded release runs

### 1. Final PR 3 (`perf/build-info-extras-proxy` @ `30eb504286` / `proxy-opt-v3`) & `simd-json` vs `main`

- [Full report, 5-round samples, heap analysis, phase profiler, and conclusions](results/release-20261213-main-pr3-simd-json/report.md)
- [Summary JSON](results/release-20261213-main-pr3-simd-json/summary.json) · [Metadata & artifact hashes](results/release-20261213-main-pr3-simd-json/metadata.json) · [V8 heap analysis (`early-cache-sync`)](results/release-20261213-main-pr3-simd-json/heap-analysis.json) · [V8 heap analysis (`loader-commit-partial`)](results/release-20261213-main-pr3-simd-json/heap-analysis-loader.json) · [Raw per-run JSONs](results/release-20261213-main-pr3-simd-json/raw)

### 2. Initial PR 3 (`perf/build-info-extras-proxy` @ `dbc826e968`) vs `main`

- [Full report, 5-round samples, heap analysis, and conclusions](results/release-20261212-main-vs-proxy/report.md)
- [Summary JSON](results/release-20261212-main-vs-proxy/summary.json) · [Metadata & artifact hashes](results/release-20261212-main-vs-proxy/metadata.json) · [V8 heap analysis (`early-cache-sync`)](results/release-20261212-main-vs-proxy/heap-analysis.json) · [V8 heap analysis (`loader-commit-readonly`)](results/release-20261212-main-vs-proxy/heap-analysis-loader.json) · [Raw per-run JSONs](results/release-20261212-main-vs-proxy/raw)

Reproduce `main` vs `proxy` comparison (`--allow-stale-versions main` records `main`'s unsynced counts while enforcing strict 10,000/10,000 checks on `proxy`):

```sh
node cases/build-info-sync/matrix.mjs results/build-info-sync-main-vs-proxy \
  --versions main,proxy --allow-stale-versions main --rounds 5 --threads 8 \
  --heap-snapshot-scenarios early-cache-sync,loader-commit-readonly
```

### 3. Initial 3-design prototype comparison (`extras` vs `simple` vs prototype `proxy`)

- [Full report, 5-round samples, heap analysis, and conclusions](results/release-20261212/report.md)
- [Summary JSON](results/release-20261212/summary.json) · [Metadata & artifact hashes](results/release-20261212/metadata.json) · [V8 heap analysis (`early-cache-sync`)](results/release-20261212/heap-analysis.json) · [V8 heap analysis (`loader-commit-readonly`)](results/release-20261212/heap-analysis-loader.json) · [Raw per-run JSONs](results/release-20261212/raw)
