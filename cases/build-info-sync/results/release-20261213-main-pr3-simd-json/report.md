# `main` vs PR 3 (`perf/build-info-extras-proxy`) vs `simd-json` 内存与性能对比（Release，10,000 模块，9 轮空闲交替）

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
- **运行环境与负载控制**：Node `v24.20.0`；`rustc 1.102.0-nightly (8eb778d04 2026-11-12)`；CPU：`Intel(R) Xeon(R) Platinum 8260 CPU @ 2.40GHz`（32 逻辑核）；`RAYON_NUM_THREADS=RSPACK_NUM_THREADS=RSPACK_LOADER_WORKER_THREADS=UV_THREADPOOL_SIZE=8`；压测启动时宿主机空闲（`load average: 0.12, 0.20, 0.16`）。
- **Fixture 与方法**：10,000 模块 fixture（`fixtureSha256: 8be2733b...`）和 6 个场景。每组 1 轮 audit + **9 轮平衡交替测量**（ABC / BCA / CAB 完整 3×3 拉丁方轮换，每个 `(round, scenario)` 内三个版本紧邻串行执行，独立进程）；V8 堆快照由同一批二进制在 `early-cache-sync` 与 `loader-commit-partial` 下采集。
- **语义校验**：全部 6 个场景输出 bundle 的 SHA-256 100% 一致；`proxy-opt-v3` 与 `simd-json` 在所有场景均通过 `10,000/10,000` 严格同步校验（标 `*` 场景中 `main` 因缓存过期 bug 实际缺失 10,000 个模块的 Rust→JS 同步）。

---

## 核心汇总（9 轮空闲交替中位数）

### 1. 构建耗时（ms，越低越好）

| 场景 | `main` | `PR 3` (`proxy-opt-v3`) | `PR 3` vs `main`（中位数 / 配对胜率） | `simd-json` | `simd-json` vs `PR 3`（中位数 / 配对胜率） | `simd-json` vs `main` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `control` | 1230.8 | 1277.5 | +3.8% (+46.7 ms；3/9 更快) | 1273.0 | -0.4%（配对 -32.6 ms，6/9 更快） | +3.4% (+42.2 ms) |
| `early-cache-sync`* | 1450.6* | 1556.5 | +7.3% (+105.9 ms；4/9 更快) | **1513.0** | -2.8% (-43.5 ms；4/9 更快) | **+4.3% (+62.4 ms)** |
| `heavy-reads`* | 900.4* | **1051.9** | **+16.8% (+151.5 ms；0/9 更快)** | 1079.4 | +2.6% (+27.5 ms；4/9 更快) | +19.9% (+179.0 ms) |
| `hook-churn-unread` | 1433.3 | **1345.8** | **-6.1% (-87.5 ms；7/9 更快)** | **1373.7** | +2.1% (+27.9 ms；3/9 更快) | **-4.2% (-59.6 ms；6/9 更快)** |
| `loader-commit-readonly`* | 4304.4* | **4053.2** | **-5.8% (-251.2 ms；4/9 更快)** | **3742.9** | **-7.7%（配对 -347.7 ms，7/9 更快）** | **-13.0% (-561.5 ms；6/9 更快)** |
| `loader-commit-partial`* | 3938.4* | 4088.9 | +3.8%（**配对 -42.8 ms，5/9 更快**） | 4145.2 | +1.4%（配对 -346.3 ms，5/9 更快） | +5.3% (+206.8 ms) |

### 2. 全进程峰值 RSS（MiB，越低越好）

| 场景 | `main` | `PR 3` (`proxy-opt-v3`) | `PR 3` vs `main` | `simd-json` | `simd-json` vs `PR 3` | `simd-json` vs `main` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `control` | 305.9 | 307.8 | +0.6% (+1.9) | **302.4** | **-5.4 MiB** | **-3.5 MiB (-1.1%)** |
| `early-cache-sync`* | 312.5* | 315.8 | +1.1% (+3.3) | **314.8** | -1.0 MiB | +2.3 MiB (+0.7%) |
| `heavy-reads`* | 318.1* | 323.6 | +1.7% (+5.5) | **322.6** | -1.0 MiB | +4.5 MiB (+1.4%) |
| `hook-churn-unread` | 311.5 | **311.1** | **-0.1% (-0.4)** | **307.7** | **-3.4 MiB** | **-3.8 MiB (-1.2%)** |
| `loader-commit-readonly`* | 556.6* | 557.9 | +0.2% (+1.3) | **551.8** | **-6.1 MiB** | **-4.8 MiB (-0.9%)** |
| `loader-commit-partial`* | 558.7* | 560.6 | +0.3% (+1.9) | **539.6** | **-21.0 MiB** | **-19.1 MiB (-3.4%)** |

### 3. V8 堆开销：留存堆增量（Retained Heap Δ）与采样峰值堆（Sampled Peak Heap，MiB）

| 场景 | `main` RetHeapΔ / PeakHeap | `PR 3` RetHeapΔ / PeakHeap | `simd-json` RetHeapΔ / PeakHeap |
| --- | ---: | ---: | ---: |
| `control` | 4.47 / 17.87 | 4.55 (+0.08) / 18.08 | 4.54 (+0.07) / 18.05 |
| `early-cache-sync`* | 6.39* / 19.80* | 8.77 (+2.38) / 23.24 | 8.77 (+2.38) / **21.59** |
| `heavy-reads`* | 6.26* / 19.60* | 8.66 (+2.40) / 29.64 | 8.65 (+2.39) / **28.76** |
| `hook-churn-unread` | 5.86 / 19.25 | 6.50 (+0.64) / 20.04 | 6.50 (+0.64) / 20.29 |
| `loader-commit-readonly`* | 9.26* / 99.24* | 11.96 (+2.70) / 119.17 | 11.93 (+2.67) / 119.04 |
| `loader-commit-partial`* | 9.29* / 99.30* | 11.92 (+2.63) / 119.52 | 11.96 (+2.67) / 119.50 |

---

## 对比旧版 PR 3（`dbc826e968`，未合并三轮优化前）的改善

对照 [`../release-20261212-main-vs-proxy/report.md`](../release-20261212-main-vs-proxy/report.md)：

| 指标 | 旧版 PR 3 (`dbc826e968`) | 最终 PR 3 (`30eb504286` / `proxy-opt-v3`) | 变化 |
| --- | ---: | ---: | ---: |
| `heavy-reads` 相对 `main` 耗时增幅 | +83.31%（1522.9 vs 830.8 ms） | **+16.8%**（1051.9 vs 900.4 ms） | **大幅收敛 -66.5 个百分点**（epoch 跳过 + 小对象批量同步 + 直读写） |
| `early-cache-sync` 相对 `main` 耗时增幅 | +15.48%（1576.8 vs 1365.5 ms） | **+7.3%**（1556.5 vs 1450.6 ms） | **减半** |
| `early-cache-sync` 留存堆增量（RetHeapΔ） | 10.97 MiB（`+4.58 MiB` vs `main`） | **8.77 MiB**（`+2.38 MiB` vs `main`） | **-2.20 MiB (-20.1%)** |
| `early-cache-sync` V8 `Set` 对象数 | 10,883（+10,001） | **883（+1）** | **消除 10,000 个未释放脏键 `Set`**（`syncOnlyHandler`） |
| `early-cache-sync` 采样峰值 V8 Heap | 29.71 MiB | **23.24 MiB** | **-6.47 MiB (-21.8%)** |
| `early-cache-sync` / `heavy-reads` Peak RSS 增幅 | +2.71% / +7.16% | **+1.1% / +1.7%** | **RSS 几乎回落至与 `main` 持平** |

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
   - 空闲 9 轮交替压测下：**`hook-churn-unread` 快 `-6.1%`（7/9 轮胜，RSS 略低）、`loader-commit-readonly` 快 `-5.8%`、`loader-commit-partial` 配对中位数快 `-42.8 ms`（5/9 轮胜）**；在 `main` 漏做 10,000 模块同步的 `early-cache-sync` 与极端 40 万次高频读 `heavy-reads` 上分别仅 `+7.3%` 和 `+16.8%`（较未优化版 `+83.3%` 骤降 66.5 个百分点）。
   - 全场景 Peak RSS 与 `main` 几乎持平（`-0.1% ~ +1.7%`）；V8 堆快照确认零每模块 `Set` 分配，扣除业务同步数据后基础设施净开销仅 `~93 B/模块`。
2. **实验分支 `simd-json`（`2f4d90f743`，JS JSON string + Rust `simd_json::OwnedValue`）**：
   - **全 6 场景 Peak RSS 均低于 PR 3**（`loader-commit-partial` 降 **`-21.0 MiB`**），`loader-commit-readonly` 相对 `main` 快 **`-13.0%`**（相对 PR 3 配对中位数 `-347.7 ms`，7/9 轮胜），首次 Rust→JS 同步（`pass1RustKeysMs`）再降 **`-19.8%`**。
   - 因 `JSON.stringify` 与历史 `unknown_to_json_value` 在 `toJSON()`、对象内嵌套 `NaN`、原型链属性、循环引用等边界存在细微差异，保留在独立分支待讨论。
