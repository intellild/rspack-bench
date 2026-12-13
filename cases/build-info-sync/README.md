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

9-round balanced alternating medians on **10,000 modules** (idle host `load average: 0.12`, release build, 8 threads, fresh serial processes, byte-identical output bundles across all 6 scenarios).

> **Note (`*`)**: On `main`, once `module.buildInfo` is cached early in `buildModule` or a loader, subsequent Rust `extras` (`hashbang`, `react_directives`) are never synced (`0/10,000` synced in `early-cache-sync` & `loader-*`; `300k/400k` reads in `heavy-reads`). Both final PR 3 (`proxy-opt-v3`) and `simd-json` pass `10,000/10,000` strict sync assertions in every scenario.

| Scenario | `main` ms | PR 3 (`proxy-opt-v3`) ms (vs `main`) | `simd-json` ms (vs `main`) | Peak RSS `main` → PR 3 → `simd-json` (MiB) | Retained Heap Δ `main` → PR 3 → `simd-json` (MiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | 1230.8 | 1277.5 (+3.8%) | 1273.0 (+3.4%) | 305.9 → 307.8 → **302.4** | 4.47 → 4.55 → 4.54 |
| `early-cache-sync`* | 1450.6* | 1556.5 (+7.3%) | **1513.0 (+4.3%)** | 312.5* → 315.8 → **314.8** | 6.39* → 8.77 → 8.77 |
| `heavy-reads`* | 900.4* | **1051.9 (+16.8%)** | 1079.4 (+19.9%) | 318.1* → 323.6 → **322.6** | 6.26* → 8.66 → 8.65 |
| `hook-churn-unread` | 1433.3 | **1345.8 (-6.1%)** | **1373.7 (-4.2%)** | 311.5 → **311.1** → **307.7** | 5.86 → 6.50 → 6.50 |
| `loader-commit-readonly`* | 4304.4* | **4053.2 (-5.8%)** | **3742.9 (-13.0%)** | 556.6* → 557.9 → **551.8** | 9.26* → 11.96 → 11.93 |
| `loader-commit-partial`* | 3938.4* | 4088.9 (+3.8%, paired -42.8 ms / 5/9 faster) | 4145.2 (+5.3%) | 558.7* → 560.6 → **539.6** | 9.29* → 11.92 → 11.96 |

### Conclusions

1. **Final PR 3 (`30eb504286`, strict `serde_json::Value` compatibility) beats `main` on unread-hook and read-only loader pipelines while keeping read-heavy overhead small**:
   - `hook-churn-unread` is **`-6.1%` faster (-87.5 ms, 7/9 paired rounds faster)** with lower RSS (`-0.1%`); `loader-commit-readonly` is **`-5.8%` faster (-251.2 ms)** even while syncing `react_directives` on all 10k modules; `loader-commit-partial` wins **5/9 paired rounds** (paired median `-42.8 ms`).
   - Compared to initial PR 3 (`dbc826e968`), `heavy-reads` time delta vs unsynced `main` drops from `+83.3%` to **`+16.8%`**, `early-cache-sync` drops from `+15.5%` to **`+7.3%`**, `early-cache-sync` retained V8 heap drops **`-2.20 MiB` (`10.97 → 8.77 MiB`)** with **zero per-module `Set` allocations** (`10,883 → 883`), and Peak RSS stays within `-0.1% ~ +1.7%` of `main` across all 6 scenarios.
   - Excluding the `+1.46 MiB` of synced `hashbang` + `react_directives` payload missing on `main`, net Proxy + WeakMap + `#buildInfo` V8 heap overhead is only **`~0.89 MiB` / 10k modules (~93 B/module)** in `early-cache-sync` and **`~1.14 MiB` (~120 B/module)** in `loader-commit-partial`.
2. **Experimental `simd-json` + JS JSON string (`2f4d90f743`) further reduces Peak RSS and loader commit time**:
   - Lowers Peak RSS vs PR 3 in all 6 scenarios (up to **`-21.0 MiB`** in `loader-commit-partial`), speeds up `loader-commit-readonly` to **`-13.0%` vs `main`** (`7/9` paired rounds faster than PR 3, paired median `-347.7 ms`), and reduces initial Rust→JS sync (`pass1RustKeysMs`) by **`-19.8%`** (`94.31 → 75.64 ms`).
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
