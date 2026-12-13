# `main` vs PR 3 (`perf/build-info-extras-proxy`) vs `simd-json` 内存与性能对比（Release，10,000 模块）

## 测试环境与版本

- **对比版本（均基于同一 `main` 基线 `8747739bfe`）**：
  - `main`（`8747739bfea8dc3c91b974e41307345d85378351`）：当前主干实现。`BuildInfo.extras` 使用 `serde_json::Map<String, Value>`，通过 `shared_properties.rs` 与 `ModuleHandle.build_info_ref` 在 N-API 侧缓存 `KnownBuildInfo`，`commitCustomFieldsToRust` 全量扫描自定义字段；**存在缓存过期 bug**（`buildModule` 或 loader 提前访问 `module.buildInfo` 后，后续 Rust 写入的 `hashbang` / `react_directives` 不会同步回已缓存 JS 对象）。Release `.node` 大小：`53,614,224` bytes。
  - `proxy-opt-v3`（对应 PR 3 最终态 [`perf/build-info-extras-proxy`](https://github.com/web-infra-dev/rspack/pull/17325) @ `30eb504286`，实测快照 `b2f7da969b`，两者生产代码仅差移除死代码 `Extras::snapshot_versions`）：
    - PR 1（[#17322](https://github.com/web-infra-dev/rspack/pull/17322)，`370145d0b1`）：通用带版本 `Extras` 容器（`IndexAtomMap<ExtraEntry>` + 全局/逐键 `AtomicU32` 版本号 + 增量 `apply_changes`）。
    - PR 2（[#17323](https://github.com/web-infra-dev/rspack/pull/17323)，`2ca8598b9b`）：将 6 个已知 symbol 描述符与 `Module.#buildInfo` 缓存迁至 JS，删除 `shared_properties.rs` 与 `ModuleHandle.build_info_ref`。
    - PR 3（[#17325](https://github.com/web-infra-dev/rspack/pull/17325)，`30eb504286`）：保持 `serde_json::Value` 与 `unknown_to_json_value` 语义 100% 不变，引入通用 `ExtrasSyncState` + 共享 handler JS `Proxy`，并整合三轮性能优化：
      1. 微任务缓存全局 `extrasGetEpoch()` 水位跳过已同步对象的 N-API 往返；`cache: false` 时使用 `syncOnlyHandler` 跳过脏键记录；
      2. `JsBuildInfoInit` 单次往返初始化 + 小对象批量同步（`SMALL_EXTRAS_BATCH_THRESHOLD = 16`）+ 安全路径直读写（跳过 `Reflect.get`/`Reflect.set`/`Reflect.has`/`Reflect.deleteProperty`/`Object.defineProperty`）；
      3. 三级紧凑脏键存储（`string | string[] | Set<string>`，阈值 16）+ 零分配 `Either` 原始布尔返回 + `JsExtrasDelta` 可选字段（省略空数组）与原地 `synced_keys` 更新。
    - Release `.node` 大小：`49,662,480` bytes（`RUST_TARGET=x86_64-unknown-linux-gnu`，含 `-Cforce-unwind-tables=no`）。
  - `simd-json`（本地实验分支 `perf/build-info-extras-simd-json` @ `2f4d90f743`，基于 PR 3，**暂未开 PR**）：Rust 原生侧存 `simd_json::OwnedValue`，JS commit 侧序列化为紧凑 JSON 文本直接存 `ExtraValue::Json(Box<str>)`；无删除的批量同步直接返回单个 JSON 对象 `JsString`，由 V8 `JSON.parse` 一次解包。Release `.node` 大小：`49,642,000` bytes（与 `proxy-opt-v3` 完全相同的构建参数）。
- **运行环境**：Node `v24.20.0`；`rustc 1.102.0-nightly (8eb778d04 2026-11-12)`；CPU：`Intel(R) Xeon(R) Platinum 8260 CPU @ 2.40GHz`（32 逻辑核）；`RAYON_NUM_THREADS=RSPACK_NUM_THREADS=RSPACK_LOADER_WORKER_THREADS=UV_THREADPOOL_SIZE=8`。
- **Fixture 与方法**：与此前压测相同的 10,000 模块 fixture（`fixtureSha256: 8be2733b...`）和 6 个场景。每组 1 轮 audit + 5 轮正式测量，独立进程串行执行，每轮轮换场景顺序与版本顺序，额外采集 `early-cache-sync` 与 `loader-commit-partial` V8 堆快照。
- **语义校验**：全部 6 个场景输出 bundle 的 SHA-256 100% 一致；`proxy-opt-v3` 与 `simd-json` 在所有场景均通过 `10,000/10,000` 严格同步校验（标 `*` 场景中 `main` 因缓存过期 bug 实际缺失 10,000 个模块的 Rust→JS 同步）。

---

## 核心汇总（5 轮中位数）

### 1. 构建耗时（ms，越低越好）

| 场景 | `main` | `PR 3` (`proxy-opt-v3`) | `PR 3` vs `main` | `simd-json` | `simd-json` vs `PR 3` | `simd-json` vs `main` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `control` | 1296.0 | 1357.1 | +4.71% (+61.1 ms) | 1329.7 | -2.02% (-27.4 ms) | +2.60% (+33.7 ms) |
| `early-cache-sync`* | 1520.9* | 1710.9 | +12.50% (+190.1 ms) | **1562.4** | **-8.68% (-148.6 ms)** | **+2.73% (+41.5 ms)** |
| `heavy-reads`* | 888.3* | **1166.5** | +31.31% (+278.2 ms) | 1198.2 | +2.72% (+31.7 ms) | +34.88% (+309.8 ms) |
| `hook-churn-unread` | 1407.6 | 1427.4 | +1.41% (+19.8 ms) | **1409.1** | -1.28% (-18.3 ms) | **+0.11% (+1.5 ms)** |
| `loader-commit-readonly`* | 4025.7* | 4123.3 | +2.43% (+97.7 ms) | **4061.1** | -1.51% (-62.2 ms) | **+0.88% (+35.5 ms)** |
| `loader-commit-partial`* | 4465.1* | 4580.8 | +2.59% (+115.6 ms) | **4308.7** | **-5.94% (-272.1 ms)** | **-3.50% (-156.4 ms)** |

### 2. 全进程峰值 RSS（MiB，越低越好）

| 场景 | `main` | `PR 3` (`proxy-opt-v3`) | `PR 3` vs `main` | `simd-json` | `simd-json` vs `PR 3` | `simd-json` vs `main` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `control` | 304.3 | 307.8 | +1.14% (+3.5) | **303.5** | **-4.3 MiB** | -0.8 MiB (-0.28%) |
| `early-cache-sync`* | 315.5* | 317.9 | +0.75% (+2.4) | **312.6** | **-5.3 MiB** | -2.9 MiB (-0.92%) |
| `heavy-reads`* | 323.0* | 326.3 | +1.02% (+3.3) | **321.1** | **-5.2 MiB** | -1.9 MiB (-0.58%) |
| `hook-churn-unread` | 312.6 | 313.6 | +0.30% (+0.9) | **307.3** | **-6.2 MiB** | -5.3 MiB (-1.69%) |
| `loader-commit-readonly`* | 554.3* | 559.7 | +0.99% (+5.5) | **554.1** | **-5.7 MiB** | -0.2 MiB (-0.04%) |
| `loader-commit-partial`* | 554.1* | 561.2 | +1.28% (+7.1) | **548.8** | **-12.4 MiB** | **-5.3 MiB (-0.95%)** |

### 3. V8 堆开销：留存堆增量（Retained Heap Δ）与采样峰值堆（Sampled Peak Heap，MiB）

| 场景 | `main` RetHeapΔ / PeakHeap | `PR 3` RetHeapΔ / PeakHeap | `simd-json` RetHeapΔ / PeakHeap |
| --- | ---: | ---: | ---: |
| `control` | 4.47 / 18.38 | 4.55 (+0.08) / 18.22 | 4.55 (+0.08) / **18.03** |
| `early-cache-sync`* | 6.38* / 19.69* | 8.78 (+2.40) / 22.86 | 8.77 (+2.39) / **21.60** |
| `heavy-reads`* | 6.25* / 19.60* | 8.65 (+2.40) / 29.64 | 8.66 (+2.40) / **28.80** |
| `hook-churn-unread` | 5.87 / 19.07 | 6.50 (+0.63) / 20.10 | 6.49 (+0.63) / 20.58 |
| `loader-commit-readonly`* | 9.26* / 99.27* | 11.96 (+2.70) / 119.10 | 11.93 (+2.67) / 118.95 |
| `loader-commit-partial`* | 9.29* / 99.31* | 11.95 (+2.66) / 119.50 | 11.93 (+2.64) / 119.46 |

---

## 对比旧版 PR 3（`dbc826e968`，未合并三轮优化前）的改善

对照 [`../release-20261212-main-vs-proxy/report.md`](../release-20261212-main-vs-proxy/report.md)：

| 指标 | 旧版 PR 3 (`dbc826e968`) | 最终 PR 3 (`30eb504286` / `proxy-opt-v3`) | 变化 |
| --- | ---: | ---: | ---: |
| `heavy-reads` 相对 `main` 耗时增幅 | +83.31%（1522.9 vs 830.8 ms） | **+31.31%**（1166.5 vs 888.3 ms） | **大幅收敛 -52.0 个百分点**（epoch 跳过 + 小对象批量同步 + 直读写） |
| `early-cache-sync` 留存堆增量（RetHeapΔ） | 10.97 MiB（`+4.58 MiB` vs `main`） | **8.78 MiB**（`+2.40 MiB` vs `main`） | **-2.19 MiB (-20.0%)** |
| `early-cache-sync` V8 `Set` 对象数 | 10,883（+10,001） | **883（+1）** | **消除 10,000 个未释放脏键 `Set`**（`syncOnlyHandler`） |
| `early-cache-sync` 采样峰值 V8 Heap | 29.71 MiB | **22.86 MiB** | **-6.85 MiB (-23.1%)** |
| `early-cache-sync` / `heavy-reads` Peak RSS 增幅 | +2.71% / +7.16% | **+0.75% / +1.02%** | **RSS 几乎回落至与 `main` 持平** |

---

## V8 堆快照精确拆解（10,000 模块）

### A. `early-cache-sync`（[`heap-analysis.json`](heap-analysis.json)）

| V8 对象类别 | `main` | `PR 3` (`proxy-opt-v3`) | `simd-json` | `PR 3 - main` 归因 |
| --- | ---: | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 205,290 / 16.22 MiB | 255,838 / 18.62 MiB | 255,861 / 18.63 MiB | `+2.40 MiB` |
| `string (length < 128)` | 28,448 / 1.73 MiB | 48,491 / 2.42 MiB | 48,495 / 2.42 MiB | `+0.69 MiB`（同步的 `hashbang` + `"use client"`，`main` 缺失） |
| `Array` + `(object elements)` | 0.17 MiB | 0.71 MiB | 0.71 MiB | `+0.54 MiB`（同步的 `react_directives` 数组，`main` 缺失） |
| `system / PropertyArray` | 11,443 / 0.68 MiB | 11,443 / 0.91 MiB | 11,443 / 0.91 MiB | `+0.23 MiB`（2 个新增 extras 属性槽位） |
| `NormalModule` + `JSProxy` | 1.14 MiB | 1.53 MiB | 1.53 MiB | `+0.39 MiB`（`#buildInfo` 槽位 `0.08` + 10k Proxy `0.31`） |
| `Set` | 882 / 0.03 MiB | **883 / 0.03 MiB** | **883 / 0.03 MiB** | **`+1 / 0.00 MiB`（零额外 `Set`！）** |
| `array ""`（WeakMap 表） | 1,423 / 0.49 MiB | 1,428 / 0.99 MiB | 1,428 / 0.99 MiB | `+0.50 MiB`（`untrackedProxyToTarget` + `syncedEpochByTarget`） |

> 扣掉 `main` 缺失的 `+1.46 MiB` 业务同步数据，最终 PR 3 的 Proxy + WeakMap + `#buildInfo` 基础设施净开销仅 **`~0.89 MiB` / 10,000 模块（~93 B/模块）**。

### B. `loader-commit-partial`（[`heap-analysis-loader.json`](heap-analysis-loader.json)）

| V8 对象类别 | `main` | `PR 3` (`proxy-opt-v3`) | `simd-json` | `PR 3 - main` 归因 |
| --- | ---: | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 245,966 / 19.09 MiB | 296,567 / 21.77 MiB | 296,642 / 21.79 MiB | `+2.68 MiB` |
| `Set` | 882 / 0.03 MiB | **883 / 0.03 MiB** | **883 / 0.03 MiB** | **`+1 / 0.00 MiB`** |
| `array ""`（WeakMap 表） | 1,428 / 0.49 MiB | 1,433 / 1.24 MiB | 1,433 / 1.24 MiB | `+0.75 MiB`（3 个 WeakMap 表） |

> 扣掉小对象批量同步拉取的 `hashbang` + `react_directives` 业务数据（`+1.46 MiB`），基础设施净开销仅 **`~1.14 MiB` / 10,000 模块（~120 B/模块）**。

---

## 分阶段打点对比（`PR 3` vs `simd-json`，5 轮轮换中位数，`heavy-reads` 模型）

| 阶段（10,000 模块） | `PR 3` (`proxy-opt-v3`) | `simd-json` | 变化 |
| --- | ---: | ---: | ---: |
| `createProxyMs` | 89.01 ms | 101.91 ms | +12.90 ms（GC 抖动区间 ~10–15 ms） |
| `setFieldsMs`（60k 写入） | 47.90 ms | 56.75 ms | +8.85 ms |
| `pass1RustKeysMs`（首次同步 `hashbang`+`react_directives`） | 94.31 ms | **75.64 ms** | **-18.67 ms (-19.8%)** |
| `pass1JsKeysMs`（60k 读） | 7.24 ms | **6.99 ms** | -0.25 ms (-3.5%) |
| `passes2to5Ms`（320k 热读） | 33.29 ms | **32.28 ms** | -1.01 ms (-3.0%) |
| `ownKeysMs`（10k `Object.keys`） | 98.58 ms | **98.17 ms** | -0.41 ms (-0.4%) |
| **`finishMakeTotalMs`** | **254.22 ms** | **232.03 ms** | **-22.19 ms (-8.7%)** |

---

## 核心结论

1. **最终 PR 3（`30eb504286`，完全保留 `serde_json::Value` 语义）**：
   - 彻底修复 `main` 提前缓存 `module.buildInfo` 丢失 Rust extras 同步的问题，6 个场景 10,000/10,000 严格通过。
   - 合并三轮优化后，全场景 Peak RSS 与 `main` 几乎持平（`+0.3% ~ +1.3%`），`early-cache-sync` 留存堆下降 `-2.19 MiB`（消除 10,000 个脏键 `Set`，基础设施净开销仅 `~93 B/模块`），极端 40 万次高频读 `heavy-reads` 相对 `main` 的增幅从 `+83.3%` 骤降至 `+31.3%`。
2. **实验分支 `simd-json`（`2f4d90f743`，JS JSON string + Rust `simd_json::OwnedValue`）**：
   - **全 6 场景 Peak RSS 均低于 PR 3 与 `main`**（相对 PR 3 降 `4.3 ~ 12.4 MiB`），且首次 Rust→JS 同步（`pass1RustKeysMs`）再降 **`-19.8%`**，`early-cache-sync` 耗时降 **`-8.7%`**（距缺失同步的 `main` 仅 `+2.7%`），`loader-commit-partial` 耗时比 PR 3 快 **`-5.9%`**、比 `main` 快 **`-3.5%`**。
   - 因 `JSON.stringify` 与历史 `unknown_to_json_value` 在 `toJSON()`、对象内嵌套 `NaN`、原型链属性、循环引用等边界存在细微差异，保留在独立分支待讨论后再决定是否合入。
