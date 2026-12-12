# BuildInfo extras 同步三方案内存与性能对比（Release，10,000 模块）

## 测试环境与版本

- **对比分支（均基于同一 base `b4543a98dc`）**：
  - `extras`（`fix/sync-build-info-extras` @ `e775c90242e91c8e1f992e7dc7f89a45393a154c`）：`AtomMap<BuildInfoExtraEntry>` + per-key version 增量同步 + `KnownBuildInfo` 存储 `synced_extras`，`module_get_build_info` / `to_jsobject(has_ptr)` 同步，全量扫描提交。Release `.node` 大小：`49,731,344` bytes。
  - `simple`（`fix/sync-build-info-extras-simple` @ `19a81fbf89a110f70bc4e970439077b866e93b2c`）：`serde_json::Map<String, Value>` + 全局 `AtomicU32` version + `ModuleHandle` 存储 `CachedBuildInfo`，版本变化时全量重同步（`define_properties` 覆盖全部 extras），全量扫描提交。Release `.node` 大小：`49,716,496` bytes（相对 `extras` `-14.5 KiB`）。
  - `proxy`（`fix/sync-build-info-extras-proxy` @ `849566a617d40de2c06867582fd064a0ae80fafe`）：基于 `fix/sync-build-info-extras`，补充全局 `AtomicU32` version 与 `BuildInfoExtras::apply_changes`；将 `KnownBuildInfo` 包裹为共享 handler 的 JS `Proxy`，用 `WeakMap` 懒追踪 JS 侧脏字段做增量提交，并在 Proxy trap 上按需从 Rust 增量同步（移除 `ModuleHandle.build_info_ref`、`shared_properties.rs` 及 `to_jsobject` 同步检查）。Release `.node` 大小：`49,724,432` bytes（相对 `extras` `-6.8 KiB`）。
- **构建配置**：默认正式 release profile（`opt-level = 3`、fat LTO、`codegen-units = 1`、`-Zbuild-std=panic_abort,std`、`-Zbuild-std-features=backtrace-trace-only`、`RUST_TARGET=x86_64-unknown-linux-gnu`、`--features plugin,info-level`），三版均使用匹配的 JS 与 native 快照。
- **运行环境**：Node `v24.20.0`；`rustc 1.102.0-nightly (8eb778d04 2026-11-12)`；CPU：`Intel(R) Xeon(R) Platinum 8260 CPU @ 2.40GHz`（32 逻辑核）；`RAYON_NUM_THREADS=RSPACK_NUM_THREADS=RSPACK_LOADER_WORKER_THREADS=UV_THREADPOOL_SIZE=8`。
- **Fixture 与方法**：10,000 个 JS 模块（二叉树导入图，每文件含 `#!/usr/bin/env node`、`'use client'` 和 64B padding，由 `experiments.RslibPlugin` 解析写入 `hashbang` 和 `react_directives`）。每组 1 轮排除在外的校验（audit）+ 5 轮正式测量，独立进程串行执行，场景顺序和版本顺序逐轮轮换。
- **指标口径**：
  - **耗时（ms）**：`rspack(config)` 到 `compiler.run` 回调结束。
  - **峰值 RSS（MiB）**：回调时 `process.resourceUsage().maxRSS`（全进程高水位，含启动初始化）。
  - **采样峰值 Heap（MiB）**：每 5 ms 采样 `process.memoryUsage().heapUsed` 的最大值。
  - **GC 后留存堆增量 `Retained Heap Δ`（MiB）**：`Compiler` 与 `Stats` 仍存活时执行 3 轮 `global.gc()` + `setImmediate` 后的 `heapUsed - baseline.heapUsed`。
- **产物校验**：全部 6 个场景下三版输出 bundle 的 SHA-256 **100% 一致**（`crossVersionBundlesEqual: true`），所有 audit 校验均验证了 10,000 个模块完整构建及导出总和 `49,995,000`。

---

## 核心汇总（5 轮中位数）

### 1. 构建耗时（ms，越低越好）

| 场景 | `extras` (ms) | `simple` (ms) | `simple` vs `extras` | `proxy` (ms) | `proxy` vs `extras` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | 1374.2 | **1254.2** | -8.73% | 1286.6 | -6.38% |
| `early-cache-sync` | 1585.9 | **1490.3** | -6.02% | 1616.2 | +1.91% |
| `heavy-reads` | 976.3 | **934.8** | -4.24% | 1676.9 | **+71.77%** |
| `hook-churn-unread` | 1484.4 | 1540.6 | +3.79% | **1382.6** | **-6.86%** |
| `loader-commit-readonly` | **3857.7** | 4766.4 | **+23.55%** | 3931.6 | +1.91% |
| `loader-commit-partial` | **3937.3** | 4638.0 | **+17.80%** | 4153.1 | +5.48% |

### 2. 全进程峰值 RSS 与 V8 留存堆增量（MiB，越低越好）

| 场景 | `extras` RSS / RetHeapΔ | `simple` RSS / RetHeapΔ | `proxy` RSS / RetHeapΔ | `simple` RetHeapΔ 变化 | `proxy` RetHeapΔ 变化 |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | 307.3 / 4.47 | **304.8 / 4.47** | 306.3 / 4.54 | -0.16% | +1.56% (+0.07 MiB) |
| `early-cache-sync` | 318.5 / **7.83** | **316.4** / 7.83 | 318.5 / 10.20 | +0.03% | **+30.24% (+2.37 MiB)** |
| `heavy-reads` | **321.0 / 7.70** | 324.6 / 7.70 | 335.1 / 10.82 | +0.09% | **+40.52% (+3.12 MiB)** |
| `hook-churn-unread` | 319.7 / 7.31 | 316.9 / 7.31 | **311.4 / 6.50** | -0.04% | **-11.13% (-0.81 MiB)** |
| `loader-commit-readonly` | **556.8 / 10.73** | 564.5 / 14.59 | 559.7 / 13.07 | **+36.01% (+3.86 MiB)** | +21.77% (+2.34 MiB) |
| `loader-commit-partial` | **556.0 / 10.70** | 563.1 / 14.59 | 558.6 / 13.07 | **+36.36% (+3.89 MiB)** | +22.08% (+2.37 MiB) |

### 3. 采样峰值 V8 Heap（MiB）

| 场景 | `extras` | `simple` | `proxy` | `simple` vs `extras` | `proxy` vs `extras` |
| --- | ---: | ---: | ---: | ---: | ---: |
| `control` | **17.80** | 17.92 | 18.45 | +0.68% | +3.61% |
| `early-cache-sync` | 20.62 | **20.56** | 28.33 | -0.29% | +37.39% |
| `heavy-reads` | **17.76** | 18.12 | 29.97 | +2.04% | +68.72% |
| `hook-churn-unread` | **20.46** | 20.56 | 20.49 | +0.47% | +0.16% |
| `loader-commit-readonly` | 99.94 | **92.31** | 119.65 | -7.64% | +19.72% |
| `loader-commit-partial` | 106.28 | **92.28** | 120.72 | -13.18% | +13.59% |

---

## V8 堆快照微观拆解（GC 后，Compiler/Stats 存活）

### A. `early-cache-sync` 堆快照（[`heap-analysis.json`](heap-analysis.json)）

| V8 对象类别 | `extras` (count / selfSize) | `simple` (count / selfSize) | `proxy` (count / selfSize) | `proxy - extras` 归因 |
| --- | ---: | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 245,176 / 17.66 MiB | 245,198 / 17.66 MiB | 275,419 / 20.04 MiB | **+30,243 节点 / +2.38 MiB** |
| `NormalModule` | 10,000 / 1.14 MiB | 10,000 / 1.14 MiB | 10,000 / 1.22 MiB | `+80 KiB`（`#buildInfo` 私有槽位 +8B/模块） |
| `KnownBuildInfo` | 10,001 / 0.31 MiB | 10,001 / 0.31 MiB | 10,001 / 0.31 MiB | 持平 |
| `system / JSProxy` | 2 / 64 B | 2 / 64 B | **10,002 / 0.31 MiB** | `+320 KiB`（10,000 个 Proxy，32B/个） |
| `Set` | 882 / 0.03 MiB | 882 / 0.03 MiB | **10,883 / 0.33 MiB** | `+320 KiB`（10,000 个 `dirtyKeys` Set） |
| `array ""`（HashTable / Set / WeakMap 底层表） | 1,421 / 0.49 MiB | 1,421 / 0.49 MiB | **11,424 / 2.13 MiB** | **`+1.64 MiB`**（10,000 个 `OrderedHashSet` + 2 个 `WeakMap` EphemeronHashTable） |

**解释**：`proxy` 单个 `JSProxy` 本身仅占 32B（10,000 个约 `0.31 MiB`），真正占大头（`~1.96 MiB`）的是 `dirtyKeysByTarget`：在 `cache: false` 时 `commitCustomFieldsToRust` 不会运行，因此凡被 JS 写入（或读取对象属性）过的模块都会长期留存一个 `Set` + `OrderedHashSet` 底层表。在 `hook-churn-unread` 场景（未写入也未读取）下，`dirtyKeysByTarget` 完全为空，且避免了 10,000 个模块上 `hashbang`/`react_directives` 的提前物化，反而比 `extras`/`simple` 节省了 `0.81 MiB` 留存堆和 `8.4 MiB` RSS。

### B. `loader-commit-readonly` 堆快照（[`heap-analysis-loader.json`](heap-analysis-loader.json)）

| V8 对象类别 | `extras` (count / selfSize) | `simple` (count / selfSize) | `proxy` (count / selfSize) | 关键发现 |
| --- | ---: | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 286,130 / **20.56 MiB** | **416,140 / 24.45 MiB** | 316,390 / 22.94 MiB | **`simple` 比 `extras` 多 +130,010 节点 / +3.89 MiB** |
| `string (length < 128)` | 58,688 / 3.57 MiB | **168,688 / 6.47 MiB** | 58,702 / 3.57 MiB | **`simple` 多出 +110,000 个非驻留字符串 (+2.90 MiB)** |
| `array (object elements)` | 10,291 / 0.38 MiB | **30,291 / 1.22 MiB** | 10,291 / 0.38 MiB | **`simple` 多出 +20,000 个数组底层元素表 (+0.84 MiB)** |
| `Object` | 52,187 / 2.17 MiB | 52,187 / **2.32 MiB** | 52,180 / 2.17 MiB | `simple` 重建对象多 `+0.15 MiB` |
| `array ""` + `Set` + `JSProxy` | 0.49 MiB | 0.49 MiB | 2.78 MiB | `proxy` 在 `finishMake` 读取数组 `react_directives` 时触发了 `markDirty`，重建了 10,000 个 `Set` |

**`simple` 在 loader 场景暴增 +3.89 MiB 与 +18~24% 耗时的根本原因**：
1. `seed-loader.cjs` 写入的 8 个字段包含 11 个 JS 常量池驻留字符串和 2 个 COW 字面量数组，提交到 Rust `BuildInfoExtras`。
2. 随后的 Rust 解析阶段，`ReactDirectivesParserPlugin` 写入 `react_directives` 导致 `extras.version()` 递增。
3. 在 `finishMake` 触发同步时：
   - **`extras` 与 `proxy`** 通过 per-key version 增量 diff，只物化新增的 `react_directives`，原有 8 个字段保留 JS 常量池共享字符串与 COW 数组。
   - **`simple`** 采用全量重同步，把所有 9 个字段从 Rust `serde_json::Value` 通过 `napi_create_string_utf8` / `napi_create_array` 全量重新物化并 `define_properties` 覆盖——为 10,000 个模块重复分配了 **110,000 个独立 V8 字符串（+2.90 MiB）** 和 **20,000 个非 COW 数组底层表（+0.84 MiB）**，同时导致构建耗时多出 **700~900 ms（+18%~24%）**，且破坏了未修改对象字段的 JS 引用相等性（`===`）。

---

## 逐轮原始样本（5 轮）

| 场景 | 版本 | 5 轮耗时 (ms) | 5 轮峰值 RSS (MiB) | 5 轮 RetHeapΔ (MiB) |
| --- | --- | --- | --- | --- |
| `control` | `extras` | 1406.7, 1428.2, 1186.4, 1212.2, 1374.2 | 305.8, 310.8, 308.9, 305.9, 307.3 | 4.47, 4.48, 4.46, 4.47, 4.47 |
| `control` | `simple` | 1153.7, 1141.9, 1283.0, 1281.3, 1254.2 | 304.6, 305.3, 308.9, 302.1, 304.8 | 4.46, 4.46, 4.47, 4.47, 4.47 |
| `control` | `proxy` | 1170.3, 1247.8, 1286.6, 1340.4, 1370.8 | 306.3, 307.5, 307.6, 305.2, 303.3 | 4.54, 4.53, 4.55, 4.54, 4.55 |
| `early-cache-sync` | `extras` | 1585.9, 1673.8, 1448.7, 1608.4, 1318.3 | 321.2, 317.7, 320.6, 318.5, 312.9 | 7.83, 7.83, 7.84, 7.83, 7.84 |
| `early-cache-sync` | `simple` | 1540.1, 1490.3, 1320.7, 1405.6, 1587.7 | 315.3, 317.6, 311.9, 316.4, 319.3 | 7.84, 7.84, 7.82, 7.83, 7.83 |
| `early-cache-sync` | `proxy` | 1587.4, 1785.5, 1652.4, 1616.2, 1569.2 | 320.5, 315.8, 324.0, 318.2, 318.5 | 10.20, 10.20, 10.20, 10.19, 10.19 |
| `heavy-reads` | `extras` | 875.0, 976.3, 1069.7, 1021.4, 926.7 | 320.8, 319.8, 322.4, 321.0, 327.9 | 7.70, 7.70, 7.70, 7.70, 7.70 |
| `heavy-reads` | `simple` | 915.7, 997.5, 934.8, 780.5, 966.7 | 328.6, 324.9, 320.6, 320.1, 324.6 | 7.70, 7.70, 7.70, 7.70, 7.70 |
| `heavy-reads` | `proxy` | 1609.1, 1789.3, 1421.8, 1676.9, 1685.8 | 337.5, 331.5, 335.1, 341.5, 333.1 | 10.82, 10.82, 10.82, 10.82, 10.82 |
| `hook-churn-unread` | `extras` | 1365.4, 1376.7, 1484.4, 1551.6, 1501.8 | 319.7, 318.1, 322.9, 315.0, 322.6 | 7.31, 7.32, 7.32, 7.31, 7.31 |
| `hook-churn-unread` | `simple` | 1389.7, 1540.6, 1596.8, 1396.3, 1549.6 | 319.8, 314.5, 316.9, 314.9, 328.4 | 7.30, 7.31, 7.32, 7.30, 7.39 |
| `hook-churn-unread` | `proxy` | 1382.6, 1392.4, 1383.9, 1301.1, 1344.4 | 307.3, 314.7, 312.7, 309.4, 311.4 | 6.49, 6.50, 6.50, 6.50, 6.49 |
| `loader-commit-readonly` | `extras` | 3855.0, 3716.2, 3961.7, 3857.7, 4884.4 | 565.0, 564.1, 556.8, 550.5, 556.4 | 10.70, 10.74, 10.70, 10.73, 10.73 |
| `loader-commit-readonly` | `simple` | 4795.3, 3905.6, 5536.1, 3857.5, 4766.4 | 557.2, 562.9, 567.1, 567.8, 564.5 | 14.62, 14.59, 14.59, 14.69, 14.59 |
| `loader-commit-readonly` | `proxy` | 4785.5, 3918.9, 3931.6, 3600.4, 4921.5 | 553.7, 562.2, 559.7, 575.1, 556.5 | 13.10, 13.07, 13.07, 13.07, 13.10 |
| `loader-commit-partial` | `extras` | 4776.0, 3670.7, 4467.8, 3733.3, 3937.3 | 555.8, 561.1, 556.0, 558.6, 546.9 | 10.73, 10.70, 10.70, 10.70, 10.70 |
| `loader-commit-partial` | `simple` | 4433.5, 4638.0, 4581.6, 5171.4, 5525.3 | 565.6, 566.1, 563.1, 553.9, 553.6 | 14.59, 14.59, 14.59, 14.62, 14.59 |
| `loader-commit-partial` | `proxy` | 3608.5, 3603.4, 4848.2, 4153.1, 4780.4 | 558.9, 558.6, 551.3, 552.1, 560.4 | 13.07, 13.07, 13.07, 13.07, 13.10 |

---

## 综合结论与选型建议

| 维度 | `extras` (`fix/sync-build-info-extras`) | `simple` (`fix/sync-build-info-extras-simple`) | `proxy` (`fix/sync-build-info-extras-proxy`) |
| --- | --- | --- | --- |
| 语义完整性 | 支持 per-key 增量同步与对象身份保留；但不支持跨非增量重跑（本地 version 可能碰撞）及脱离 module 访问的 `savedBuildInfo` 直接读取 | 支持全局 version（修复连续非增量重跑）；但全量覆盖会破坏未改字段的对象引用与驻留共享，且不支持脱离 module 的 `savedBuildInfo` 直接读取 | **语义最完整**：支持脱离 module 的 `savedBuildInfo` 直接读取、连续非增量重跑、per-key 增量同步、JS 写入/删除精准追踪与冲突安全的增量 `apply_changes` |
| 高频属性读取性能 | **优**（普通 V8 属性访问，`heavy-reads` 976 ms） | **优**（普通 V8 属性访问，`heavy-reads` 935 ms） | **明显劣化**（每次自定义属性读取均过 Proxy + N-API 检查，`heavy-reads` 1677 ms，**+71.8%**） |
| 有多个 JS custom fields + Rust 写入时的同步开销 | **优**（per-key 增量 diff，只物化新增键） | **劣**（全量重新物化全部字段，耗时 **+18%~24%**、留存堆 **+3.89 MiB / +36%**） | **良**（增量 diff 避免了 `simple` 的全量物化退化，但多次 `set`/`get` trap 抵消了增量 commit 的收益，耗时比 `extras` 慢 2%~5%） |
| 仅缓存未再读取场景（`hook-churn-unread`） | 中（在 `succeedModule` 提前同步） | 中（在 `succeedModule` 提前同步 + `finishModules`/`finishMake` 检查） | **最优**（完全懒同步，耗时 **-6.9% / -10.3%**，RSS **-2.6%**，留存堆 **-11.1%**） |
| V8 留存堆内存（10,000 模块） | **最低**（无 Proxy 与 `dirtyKeys` Set 开销） | 无多字段重同步时最低；存在多字段重同步时**最高**（+3.89 MiB） | 写入场景多 **+2.3~3.1 MiB**（主要是 10,000 个 `dirtyKeys` Set/表约 ~2.0 MiB + 10,000 个 JSProxy 0.31 MiB）；全进程 RSS 基本持平（除 `heavy-reads` +4.4%） |
| Release 二进制体积 | 49,731,344 B（基线） | **49,716,496 B**（-14.5 KiB） | 49,724,432 B（-6.8 KiB） |

### 核心结论

1. **三者综合对比**：
   - **`extras`（补充 `simple` 的全局 `AtomicU32` version 后）在通用内存与吞吐上综合表现最好**：既有与普通 JS 对象一致的高频读性能（`heavy-reads` 无回退），又通过 per-key 增量同步避免了 `simple` 在多 custom fields + Rust 更新场景下 +18%~24% 耗时与 +3.89 MiB 留存堆的严重退化。
   - **`simple` 胜在代码极简、二进制最小、纯小对象/无 JS extra 场景略快（~4%~8%）**，但其全量 `define_properties` 重同步在 loader 写入多字段后再发生 Rust extras 更新时会重新物化全部未变化字段（非驻留字符串 + 非 COW 数组），在 10,000 模块规模下放大出显著的 CPU 和堆内存回退。
   - **`proxy` 在语义和懒同步上有独特优势**（彻底解决 `savedBuildInfo` 脱离 module 访问的过期问题、修复清空全部自定义字段无法提交的问题、支持无冲突增量提交、在 `hook-churn-unread` 场景时间/RSS/留存堆全面最优），但**在当前实现下为每次属性访问都跨 N-API 检查版本，且为每个写入/对象读取过的模块留存了 `Set`，导致 `heavy-reads` 慢 +71.8%、写入场景 V8 留存堆增加 +2.3~3.1 MiB**。

2. **如果后续要采用 `proxy` 方案，数据直接指出了两个高收益优化方向**：
   - **消除读热路径的 N-API 穿越**：通过 JS 可直接读取的全局/编译器级版本号（例如单次编译内共享 epoch，仅在 epoch 变化时才调用 `buildInfoSyncExtras`），可将 `heavy-reads` 的 490,000 次 N-API 调用降到每模块最多 1 次，基本消除 +71.8% 的读开销。
   - **压缩脏键追踪内存**：仅在 `cache` 启用（或真正需要提交到 Rust 的阶段）追踪脏键，或用单键字符串/数组替代 `Set`（单模块通常仅改 1~2 个键，避免为每个模块分配 `Set` + `OrderedHashSet`），可消除 `proxy` 约 80%（~2 MiB / 10k 模块）的额外 V8 留存堆开销。
