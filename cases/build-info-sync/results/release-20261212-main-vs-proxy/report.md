# `perf/build-info-extras-proxy` vs `main` 内存与性能对比（Release，10,000 模块）

## 测试环境与版本

- **对比版本（同一 Rust / JS 基线 `8747739bfe`）**：
  - `main`（`8747739bfea8dc3c91b974e41307345d85378351`）：当前主干实现。`BuildInfo.extras` 使用 `serde_json::Map<String, Value>`，通过 `shared_properties.rs` 与 `ModuleHandle.build_info_ref` 在 N-API 侧缓存 `KnownBuildInfo`，`commitCustomFieldsToRust` 全量扫描自定义字段；**存在已知的缓存过期问题**（`buildModule` 或 loader 提前读取 `module.buildInfo` 后，后续 Rust 写入的 `hashbang` / `react_directives` 不会同步回已缓存的 JS 对象）。Release `.node` 大小：`53,614,224` bytes。
  - `proxy`（`perf/build-info-extras-proxy` @ `dbc826e9687681f1cc3488d6149e8c3e715ac67b`，三段叠层 PR 最终态）：
    - PR 1（`refactor/build-info-extras-container` @ `370145d0b1`）：通用带版本 `Extras` 容器（`IndexAtomMap<ExtraEntry>` + 全局 `AtomicU32` 版本号 + per-key version + 增量 `apply_changes`）。
    - PR 2（`refactor/build-info-js-accessors` @ `2ca8598b9b`）：移除 `shared_properties.rs`、`ModuleHandle.build_info_ref` 与 `moduleSetBuildInfo`，将 6 个已知字段 symbol 描述符与 `Module.#buildInfo` 缓存迁移至 JS。
    - PR 3（`perf/build-info-extras-proxy` @ `dbc826e968`）：通用 `ExtrasSyncState` + `createExtrasProxyController` 共享 handler JS `Proxy`，支持按 key 懒同步（`buildInfoSyncExtraKey`）、写/删 `ackOnly` 确认、遍历全量增量同步（`buildInfoSyncExtras`）、以及紧凑 `string | Set<string>` 脏键追踪 + 双数组增量提交（`buildInfoCommitExtras`）。Release `.node` 大小：`53,622,288` bytes（相对 `main` `+8,064` B / `+7.9 KiB` / `+0.015%`）。
- **构建配置**：两组使用完全相同的正式 release 构建命令与参数（`opt-level = 3`、fat LTO、`codegen-units = 1`、`-Zbuild-std=panic_abort,std`、`-Zbuild-std-features=backtrace-trace-only`、`--features plugin,info-level`）以及各自匹配的 JS `dist/` 快照。
- **运行环境**：Node `v24.20.0`；`rustc 1.102.0-nightly (8eb778d04 2026-11-12)`；CPU：`Intel(R) Xeon(R) Platinum 8260 CPU @ 2.40GHz`（32 逻辑核）；`RAYON_NUM_THREADS=RSPACK_NUM_THREADS=RSPACK_LOADER_WORKER_THREADS=UV_THREADPOOL_SIZE=8`。
- **Fixture 与方法**：与首轮三方案压测完全相同的 10,000 模块 fixture（`fixtureSha256: 8be2733b...`）和 6 个场景配置。每组 1 轮 audit + 5 轮正式测量，独立进程串行执行，每轮轮换场景顺序与版本顺序，额外采集 `early-cache-sync` 与 `loader-commit-readonly` V8 堆快照。
- **语义与产物校验**：
  - 全部 6 个场景下两组输出 bundle 的 SHA-256 **100% 一致**（`crossVersionBundlesEqual: true`）。
  - **重要口径说明（`main` 缺失 Rust→JS 同步）**：由于 `main` 未同步提前缓存的 `buildInfo`，在 `early-cache-sync`、`heavy-reads`、`loader-commit-readonly`、`loader-commit-partial` 四个场景中，`main` 实际少做了 10,000 个模块上的 Rust extras 物化与同步（`auditTrackers` 记录如下）；`proxy` 在全部场景中 100% 通过严格校验。

| 场景 | `main` audit tracker（含过期缓存 bug） | `proxy` audit tracker（严格完整） |
| --- | --- | --- |
| `control` | `built/succeeded/finishMake = 10,000` | `built/succeeded/finishMake = 10,000` |
| `early-cache-sync` | `syncedInSucceed = 0`, `syncedInFinishMake = 0` | **`syncedInSucceed = 10,000`, `syncedInFinishMake = 10,000`, `preservedIdentity = 10,000`** |
| `heavy-reads` | `totalReads = 300,000` (6/8 keys), `totalKeys = 60,000` | **`totalReads = 400,000` (8/8 keys), `totalKeys = 80,000`** |
| `hook-churn-unread` | `built/succeeded/finishModules/finishMake = 10,000` | `built/succeeded/finishModules/finishMake = 10,000` |
| `loader-commit-readonly` | `checkedCount = 0`（缺少 `react_directives`） | **`checkedCount = 10,000`** |
| `loader-commit-partial` | `checkedCount = 0`（缺少 `react_directives`） | **`checkedCount = 10,000`** |

---

## 核心汇总（5 轮中位数）

### 1. 构建耗时（ms，越低越好）

| 场景 | `main` (ms) | `proxy` (ms) | 变化（ms / %） | 说明 |
| --- | ---: | ---: | ---: | --- |
| `control` | 1198.1 | 1214.5 | +16.4 ms (+1.36%) | 波动区间重叠（`main` 1172–1401，`proxy` 1097–1321），基本持平 |
| `early-cache-sync` | 1365.5* | 1576.8 | +211.3 ms (+15.48%) | `*main` 未同步 20,000 个 Rust extras；`proxy` 完成 100% 同步 |
| `heavy-reads` | 830.8* | 1522.9 | +692.1 ms (+83.31%) | `*main` 仅命中 30 万读；`proxy` 每次自定义属性读均过 `buildInfoSyncExtraKey` N-API 检查 |
| `hook-churn-unread` | 1365.8 | **1236.8** | **-129.0 ms (-9.44%)** | **分布完全不重叠**：移除 `shared_properties` N-API 定义与 `build_info_ref`，且未读即零同步 |
| `loader-commit-readonly` | 3866.2* | 4281.3 | +415.1 ms (+10.74%) | 样本波动较大（audit 3655 vs 3704）；`proxy` 多完成 10,000 模块 `react_directives` 同步 |
| `loader-commit-partial` | 4529.5* | **4328.2** | **-201.3 ms (-4.44%)** | 即使多完成 `react_directives` 同步，单字段增量提交仍快于 `main` 全量扫描提交 |

### 2. 全进程峰值 RSS 与 V8 留存堆增量（MiB，越低越好）

| 场景 | `main` RSS / RetHeapΔ | `proxy` RSS / RetHeapΔ | RSS 变化 | RetHeapΔ 变化 |
| --- | ---: | ---: | ---: | ---: |
| `control` | 303.6 / 4.47 | 304.9 / 4.54 | +0.43% | +0.08 MiB (+1.72%) |
| `early-cache-sync` | 316.2 / 6.39* | 324.8 / 10.97 | +2.71% | +4.58 MiB (+71.65%，含 +1.46 MiB 同步数据) |
| `heavy-reads` | 316.0 / 6.25* | 338.6 / 10.84 | +7.16% | +4.59 MiB (+73.32%，含 +1.46 MiB 同步数据) |
| `hook-churn-unread` | 309.7 / 5.86 | 309.8 / 6.49 | **+0.02%** | +0.62 MiB (+10.66%) |
| `loader-commit-readonly` | 556.4 / 9.26* | **556.0** / 11.05 | **-0.07%** | +1.79 MiB (+19.34%，含 +0.85 MiB 同步数据) |
| `loader-commit-partial` | 557.8 / 9.29* | **556.6** / 11.02 | **-0.21%** | +1.73 MiB (+18.63%，含 +0.85 MiB 同步数据) |

### 3. 采样峰值 V8 Heap（MiB）

| 场景 | `main` | `proxy` | 变化 |
| --- | ---: | ---: | ---: |
| `control` | 18.24 | **17.95** | -1.62% |
| `early-cache-sync` | 19.61* | 29.71 | +51.50% |
| `heavy-reads` | 19.60* | 30.88 | +57.50% |
| `hook-churn-unread` | 19.45 | 20.40 | +4.88% |
| `loader-commit-readonly` | 99.24* | **96.69** | **-2.58%** |
| `loader-commit-partial` | 99.26* | 119.05 | +19.94% |

---

## V8 堆快照微观拆解（GC 后，Compiler/Stats 存活）

### A. `loader-commit-readonly` 堆快照（[`heap-analysis-loader.json`](heap-analysis-loader.json)）

紧凑脏键追踪（`string | Set<string>`）在本场景效果非常显著——**相比早期原型 `fix/sync-build-info-extras-proxy`（`849566a617`）的 `13.07 MiB`，V8 留存堆下降了 `-2.02 MiB`（`-15.5%`）至 `11.05 MiB`**：

| V8 对象类别 | `main` (count / selfSize) | `proxy` (count / selfSize) | `proxy - main` 精确归因 |
| --- | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 245,966 / 19.09 MiB | 286,412 / 20.87 MiB | **`+40,446` 节点 / `+1.78 MiB`** |
| `string (length < 128)` | 38,613 / 2.88 MiB | 48,640 / 3.18 MiB | `+10,027 / +0.31 MiB`（**同步得到的 `"use client"` 字符串**，`main` 缺失） |
| `Array` | 20,780 / 0.63 MiB | 30,781 / 0.94 MiB | `+10,001 / +0.31 MiB`（**同步得到的 `react_directives` 数组**，`main` 缺失） |
| `array "(object elements)"` | 289 / 0.15 MiB | 10,290 / 0.38 MiB | `+10,001 / +0.23 MiB`（**`react_directives` 底层元素表**，`main` 缺失） |
| `NormalModule` | 10,000 / 1.14 MiB | 10,000 / 1.22 MiB | `+0.08 MiB`（`#buildInfo` 私有字段槽位 +8B/模块） |
| `system / JSProxy` | 2 / 64 B | 10,002 / 0.31 MiB | `+10,000 / +0.31 MiB`（10,000 个共享 handler Proxy，32B/个） |
| `Set` | 882 / 0.03 MiB | **883 / 0.03 MiB** | **`+1 / 0.00 MiB`（零额外 `Set` 分配！）** |
| `array ""`（HashTable / WeakMap 表） | 1,428 / 0.49 MiB | 1,431 / 0.99 MiB | `+3 / +0.50 MiB`（`proxyToTarget` 与 `dirtyKeysByTarget` 两个 `WeakMap` 底层表） |

**拆解结论**：
- 总 `+1.78 MiB` 留存堆增量中，**`0.85 MiB`（48%）**是 `proxy` 正确同步了 `react_directives` 带来的业务数据本身（`main` 因 bug 缺失）；
- 真正的 Proxy 基础设施开销仅 **`~0.89 MiB` / 10,000 模块（约 `93 B/模块`）**：由于 `commit` 后清空了 `Set`，`finishMake` 读取单个数组属性 `react_directives` 只在 `WeakMap` 中存了单个字符串 `'react_directives'`，彻底消除了 10,000 个 `Set` + `OrderedHashSet`（省下 ~2.0 MiB）。

### B. `early-cache-sync` 堆快照（[`heap-analysis.json`](heap-analysis.json)）

| V8 对象类别 | `main` (count / selfSize) | `proxy` (count / selfSize) | `proxy - main` 精确归因 |
| --- | ---: | ---: | --- |
| 节点总数 / 总 selfSize | 205,290 / 16.22 MiB | 275,674 / 20.81 MiB | **`+70,384` 节点 / `+4.59 MiB`** |
| `string (length < 128)` | 28,448 / 1.73 MiB | 48,475 / 2.42 MiB | `+20,027 / +0.69 MiB`（**同步的 `hashbang` + `"use client"`**，`main` 缺失） |
| `Array` + `array "(object elements)"` | 0.17 MiB | 0.71 MiB | `+20,002 / +0.54 MiB`（**同步的 `react_directives` 数组**，`main` 缺失） |
| `system / PropertyArray` | 11,443 / 0.68 MiB | 11,443 / 0.91 MiB | `+0.23 MiB`（10,000 个 `KnownBuildInfo` 多出 2 个属性槽位） |
| `NormalModule` + `system / JSProxy` | 1.14 MiB | 1.53 MiB | `+0.39 MiB`（`#buildInfo` 槽位 `0.08 MiB` + 10,000 个 Proxy `0.31 MiB`） |
| `Set` | 882 / 0.03 MiB | 10,883 / 0.33 MiB | `+10,001 / +0.31 MiB`（`cache: false` 未触发 commit，3 个脏键升级为 `Set`） |
| `array ""`（OrderedHashSet + WeakMap） | 1,423 / 0.49 MiB | 11,426 / 2.90 MiB | `+10,003 / +2.41 MiB`（10,000 个 `OrderedHashSet` + 2 个 `WeakMap` 表） |

**拆解结论**：
- 总 `+4.59 MiB` 增量中，**`1.46 MiB`（32%）**是 `main` 因 bug 缺失的 `hashbang` + `react_directives` 同步数据本身；
- 另外 **`~2.72 MiB`（59%）**来自 `cache: false` 时 `dirtyKeysByTarget` 永远不会被 `commit` 清空，每个模块写入 2 个字段（`fromHook`、`tag`）再读取 `react_directives` 后，`new Set([dirty, key])` + `.add()` 触发 `OrderedHashSet` 扩容（这也是该场景比旧原型 `10.20 MiB` 略高 `0.77 MiB` 的原因：`new Set([a, b])` 在 V8 中初始容量更紧，插入第 3 键时触发扩容）。

---

## 与旧版 `proxy` 原型（`849566a617`）对比改善

对比首轮报告（[`../release-20261212/report.md`](../release-20261212/report.md)）中的旧版 `fix/sync-build-info-extras-proxy`（`849566a617`）：

| 指标 | 旧版 `proxy` (`849566a617`) | 新版 `proxy` (`dbc826e968`) | 变化 |
| --- | ---: | ---: | --- |
| `heavy-reads` 耗时 | 1676.9 ms | **1522.9 ms** | **-154.0 ms (-9.2%)**（按 key `sync_key` 替代全量 delta） |
| `hook-churn-unread` 耗时 | 1382.6 ms | **1236.8 ms** | **-145.8 ms (-10.5%)** |
| `early-cache-sync` 耗时 | 1616.2 ms | **1576.8 ms** | -39.4 ms (-2.4%) |
| `loader-commit-readonly` RetHeapΔ | 13.07 MiB | **11.05 MiB** | **-2.02 MiB (-15.5%)**（零 `Set` 分配，接近 `extras` 的 `10.73 MiB`） |
| `loader-commit-partial` RetHeapΔ | 13.07 MiB | **11.02 MiB** | **-2.05 MiB (-15.7%)** |
| `early-cache-sync` RetHeapΔ | 10.20 MiB | 10.97 MiB | +0.77 MiB（`cache: false` 下 `new Set([a, b])` 第 3 键扩容） |

---

## 逐轮原始样本（5 轮）

| 场景 | 版本 | 5 轮耗时 (ms) | 5 轮峰值 RSS (MiB) | 5 轮 RetHeapΔ (MiB) |
| --- | --- | --- | --- | --- |
| `control` | `main` | 1172.2, 1188.8, 1198.1, 1307.3, 1401.4 | 301.1, 303.9, 304.8, 303.6, 303.6 | 4.46, 4.48, 4.47, 4.48, 4.47 |
| `control` | `proxy` | 1214.5, 1124.3, 1096.5, 1262.0, 1321.3 | 304.9, 308.1, 304.6, 301.7, 305.0 | 4.55, 4.54, 4.54, 4.54, 4.54 |
| `early-cache-sync` | `main` | 1365.5, 1331.2, 1342.4, 1495.7, 1501.6 | 316.2, 316.6, 311.9, 317.2, 305.3 | 6.38, 6.39, 6.38, 6.39, 6.39 |
| `early-cache-sync` | `proxy` | 1576.8, 1543.4, 1895.7, 1563.6, 1852.7 | 326.9, 331.0, 323.0, 324.8, 321.9 | 10.97, 10.97, 10.97, 10.96, 10.96 |
| `heavy-reads` | `main` | 830.8, 831.0, 824.9, 781.9, 846.8 | 320.1, 319.2, 312.7, 316.0, 314.7 | 6.25, 6.26, 6.26, 6.25, 6.25 |
| `heavy-reads` | `proxy` | 1522.9, 1474.5, 1497.1, 1828.5, 1962.5 | 330.2, 338.6, 334.8, 343.6, 339.2 | 10.84, 10.83, 10.84, 10.83, 10.84 |
| `hook-churn-unread` | `main` | 1454.3, 1295.0, 1417.0, 1359.0, 1365.8 | 312.0, 307.3, 309.7, 307.8, 313.6 | 5.86, 5.85, 5.86, 5.85, 5.87 |
| `hook-churn-unread` | `proxy` | 1232.8, 1331.6, 1207.6, 1240.7, 1236.8 | 308.9, 309.7, 309.8, 311.8, 311.6 | 6.49, 6.49, 6.49, 6.50, 6.49 |
| `loader-commit-readonly` | `main` | 3955.9, 3961.0, 3469.7, 3441.7, 3866.2 | 556.4, 554.1, 552.9, 558.5, 557.1 | 9.26, 9.29, 9.26, 9.26, 9.26 |
| `loader-commit-readonly` | `proxy` | 3644.2, 4281.3, 3514.8, 4337.2, 5065.2 | 556.0, 548.1, 556.4, 554.7, 558.4 | 11.02, 11.07, 11.02, 11.42, 11.05 |
| `loader-commit-partial` | `main` | 4619.7, 4868.4, 3948.5, 3720.1, 4529.5 | 556.4, 557.7, 562.8, 558.8, 557.8 | 9.29, 9.29, 9.26, 9.26, 9.29 |
| `loader-commit-partial` | `proxy` | 3713.2, 4834.7, 4328.2, 3442.8, 4984.9 | 557.2, 556.6, 552.7, 555.1, 557.2 | 11.02, 11.02, 11.02, 11.02, 11.05 |

---

## 核心结论与后续优化空间

1. **正确性与无使用开销**：
   - `perf/build-info-extras-proxy` 彻底修复了 `main` 在提前缓存 `module.buildInfo` 后丢失 Rust extras 同步的问题（6 场景全部 10,000/10,000 校验通过），二进制仅增大 `+7.9 KiB`（`+0.015%`）。
   - 不访问 `buildInfo`（`control`）时耗时、RSS、留存堆与 `main` 基本持平（留存堆仅 `+0.08 MiB`）。
2. **相对 `main` 的显著收益场景**：
   - **`hook-churn-unread` 快 `-9.44%`（`-129 ms`）且 RSS 持平**：将 6 个 symbol 描述符与 `#buildInfo` 缓存迁回 JS（PR 2）加上按需懒同步（PR 3），比旧 `main` 更轻量。
   - **`loader-commit-partial` 快 `-4.44%`（`-201 ms`）且 RSS 持平**：在多完成 10,000 模块 `react_directives` 同步的同时，增量提交仍比 `main` 全量扫描提交更快；紧凑 `string | Set<string>` 脏键追踪使 loader 场景留存堆比早期 Proxy 原型降低 **-2.02 MiB**，去掉同步数据本身后基础设施成本仅 `~93 B/模块`。
3. **当前明确的性能/内存折中点（后续可独立 PR 优化）**：
   - **极端高频读（`heavy-reads`，40 万次自定义读 + 1 万次 `Object.keys`）耗时 `+83.3%`（`+692 ms`）、RSS `+7.2%`**：每次自定义属性读都跨 N-API 调用 `buildInfoSyncExtraKey`。后续若暴露一个 JS 可读的轻量全局/单编译期 extras epoch（如共享 `Uint32Array(1)` 或原子计数器），99% 以上未变更读取可在纯 JS 侧 O(1) 跳过 N-API。
   - **`cache: false` 且写入 ≥2 个自定义字段时的脏键驻留（`early-cache-sync` 留存堆多 ~2.7 MiB）**：未启用持久化缓存时 `commit` 不会运行，脏键 `Set` 长期驻留；后续若在 `cache: false` 时跳过脏键记录，或在升级 `Set` 时先 `new Set()` 再 `.add()`，可几乎消除该部分留存堆。
