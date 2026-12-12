# Extra JSON Micro-benchmark Report: `simd-json` vs `serde_json::Value` vs JSON `String`

- **Date:** 2026-12-12
- **Host:** Linux x86_64, Intel Xeon Platinum 8260 @ 2.40 GHz (32 logical CPUs, 62.7 GiB RAM, NUMA node 0 pinned via `taskset -c 0-15`)
- **Toolchain:** `rustc 1.102.0-nightly (8eb778d04 2026-11-12)`, `--release` (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`)
- **Crate versions (matched to Rspack `Cargo.lock`):**
  - `serde_json = 1.0.154` (unified Rspack features: `std`, `preserve_order`, `raw_value`, `unbounded_depth`; plus control run without `preserve_order`)
  - `simd-json = 0.17.3` (unified Rspack features: `runtime-detection`, `serde_impl`, `swar-number-parsing`, backed by `halfbrown = 0.4.0` + `value-trait = 0.12.2`)
  - `hstr = 5.0.0`, `rustc-hash = 2.1.3`, `mimalloc = 0.1.48`
- **Methodology:** `BATCH = 10,000` modules, 3 warmup rounds + 15 measured rounds, **interleaved rotated round-robin (`round % k`)** across all 8 implementations with bounded adaptive inner repetitions. Timing uses `mimalloc`; exact allocation counts and retained heap bytes use a `System`-backed counting allocator.

## 1. Executive Conclusion

1. **DOM vs DOM (`simd-json` vs `serde_json::Value`):** In Rspack's real build configuration (`serde_json/preserve_order` enabled via Cargo feature unification), **`simd_json::OwnedValue` / `simd_json::owned::Object` beats `serde_json::Value` / `serde_json::Map` in 16/16 scenarios** — 1.14×–3.08× faster and 40%–59% less retained memory — primarily because `preserve_order` bloats `size_of::<serde_json::Value>()` from **32 B → 72 B** (3× larger than `OwnedValue`'s 24 B) and `serde_json::Map` from **24 B → 72 B**.
2. **Storing JSON as `String` (`atom_json_str` & `whole_json_str`) vs DOM (`simd_json::OwnedValue`):**
   - **Memory, equality, pre-serialized JS ingest, and cache codec:** JSON strings win massively — provided they are **compacted** via a reusable scratch buffer instead of storing raw `serde_json::to_string` (128 B initial cap) or `simd_json::Writable::encode` (1024 B initial cap) outputs:
     - `whole_json_str` (`Option<String>`): **24 B** empty, **58–96 B** on `rslib`/`esm_library`, **245 B** on 8-field nested loader (**-91%** vs `serde_map`, **-82%** vs `atom_simd_owned`), **23.8× faster** equality (`memcmp`), **13×–60× faster** cache & pre-serialized JS ingest.
     - `atom_json_str` (`BuildInfoExtras<String>`, per-key JSON string): **845 B** on 8-field nested loader (**-40%** vs `atom_simd_owned`, **-67%** vs `atom_serde`), **2.1× faster** equality (`321 ns` vs `676 ns`), **2.7× faster** pre-serialized ingest (`627 ns` vs `1694 ns`), zero cache JSON codec.
   - **Structured Rust reads & incremental multi-key writes:** JSON strings pay a heavy parse/re-encode penalty:
     - Rust reads are **2.9×–7.3× slower** than `simd-json` DOM (`hashbang_read`: `52.1 / 64.9 ns` vs `18.0 ns`; `react_directives_read`: `156.9 / 173.8 ns` vs `44.1 ns`; `loader_8fields_iter_read`: `1875 / 1358 ns` vs `186–351 ns`).
     - Multi-plugin incremental writes crush `whole_json_str`: `rslib_combined_lifecycle` takes **979.9 ns** (2.5×–2.9× slower than `simd-json` DOM) and `rslib_unchanged_overwrite` takes **1195.9 ns** (4.4×–5.1× slower) because adding a second key requires parse → mutate → re-serialize.
     - `atom_json_str` avoids multi-key re-parsing and retains per-key version tracking, so on `rslib_combined_lifecycle` (`596.3 ns`) it is only 1.5× slower than `atom_simd_owned` (`395.1 ns`), while beating `atom_simd_owned` on 8-field write (`1234.5` vs `1283.6 ns`), lifecycle (`1455.4` vs `1724.7 ns`), and equality (`321.4` vs `676.4 ns`).

### Critical Production Gotcha for JSON `String` Storage

Before adding a thread-local scratch writer (`to_compact_json_string`), storing the direct return value of `serde_json::to_string` (initial capacity 128 B) or `simd_json::Writable::encode` (initial capacity 1024 B) caused severe capacity bloat:
- `atom_json_str` on 8 fields bloated from **845 B → 1736 B** (worse than `atom_simd_owned`'s 1400 B and `simd_owned_obj`'s 1167 B).
- `whole_json_str` on `rslib_combined` bloated from **96 B → 1048 B** (11× wasted capacity).
Any long-lived JSON `String` storage in Rust **must** either serialize into a reused scratch buffer and `.to_owned()` an exact-sized `String`, or call `shrink_to_fit()`.

## 2. Type Sizes (`std::mem::size_of`)

| Type | Real Rspack (`preserve_order`) | Control (`BTreeMap`, no `preserve_order`) |
|---|---:|---:|
| `serde_json::Value` | **72 B** | 32 B |
| `serde_json::Map<String, Value>` | **72 B** | 24 B |
| `simd_json::OwnedValue` | **24 B** | 24 B |
| `simd_json::owned::Object` | **40 B** | 40 B |
| `simd_json::BorrowedValue<'static>` | **24 B** | 24 B |
| `simd_json::borrowed::Object<'static>` | **40 B** | 40 B |
| `BuildInfoExtras<serde_json::Value>` | 40 B | 40 B |
| `BuildInfoExtras<simd_json::OwnedValue>` | 40 B | 40 B |
| `BuildInfoExtras<simd_json::BorrowedValue<'static>>` | 40 B | 40 B |
| `BuildInfoExtras<String>` (`atom_json_str`) | 40 B | 40 B |
| `WholeJsonExtras` (`Option<String>`) | **24 B** | **24 B** |
| `Atom` (`hstr::Atom`) | 8 B | 8 B |

## 3. Timing Results — Real Rspack Features (`preserve_order` + `mimalloc`)

All values are **median ns/op** across 15 interleaved rotated rounds (`BATCH = 10,000`). Lower is better.

| Scenario | `serde_map` | `simd_owned_obj` | `simd_borrowed_obj` | `atom_serde` | `atom_simd_owned` | `atom_simd_borrowed` | `atom_json_str` | `whole_json_str` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `empty_default_lifecycle` | 9.7 | 7.9 | 7.3 | 6.0 | 5.5 | 5.6 | 5.6 | **2.2** |
| `hashbang_write_only` | 159.6 | 103.1 | 99.4 | 149.0 | 128.8 | 129.1 | 162.1 | **94.8** |
| `hashbang_lifecycle` | 196.5 | 126.5 | 117.8 | 192.0 | 152.8 | 156.7 | 185.9 | **99.6** |
| `hashbang_read_only` | 22.9 | **17.7** | 18.0 | 24.6 | 18.0 | 17.9 | 52.1 | 64.9 |
| `react_directives_1_write_only` | 227.5 | 154.3 | 144.6 | 206.9 | 179.7 | 179.9 | 214.3 | **136.5** |
| `react_directives_1_lifecycle` | 274.2 | 189.0 | 174.9 | 257.8 | 215.3 | 215.2 | 237.6 | **140.7** |
| `react_directives_2_write_only` | 340.9 | 277.3 | **263.3** | 315.5 | 297.3 | 298.4 | 343.3 | 276.6 |
| `react_directives_1_read_only` | 53.2 | **43.7** | 44.7 | 51.2 | 44.1 | 46.3 | 156.9 | 173.8 |
| `rslib_combined_lifecycle` | 556.5 | 341.0 | **305.2** | 443.3 | 395.1 | 387.1 | 596.3 | 979.9 |
| `rslib_unchanged_overwrite` | 361.4 | 233.1 | **213.0** | 314.9 | 270.5 | 270.7 | 336.0 | 1195.9 |
| `esm_runtime_chunk_lifecycle` | 160.5 | 84.3 | **63.1** | 143.6 | 115.9 | 108.2 | 111.3 | 88.2 |
| `esm_runtime_chunk_merge` | 92.0 | 49.0 | 43.2 | 71.5 | 59.0 | 58.3 | 55.2 | **2.2** |
| `loader_8fields_write_only` | 1725.2 | 821.8 | 806.1 | 1699.3 | 1283.6 | 1258.3 | 1234.5 | **523.1** |
| `loader_8fields_lifecycle` | 2180.0 | 1051.2 | 1051.4 | 2279.0 | 1724.7 | 1697.7 | 1455.4 | **542.2** |
| `loader_8fields_eq_check` | 1103.4 | 358.9 | 341.9 | 1046.1 | 676.4 | 638.7 | 321.4 | **43.4** |
| `loader_8fields_iter_read` | 338.7 | 186.2 | **174.1** | 482.8 | 350.6 | 330.8 | 1875.0 | 1358.0 |

## 4. Allocations & Retained Memory per Module (`counting-alloc`)

Format: `retained_total_bytes / allocs_per_op`, where `retained_total_bytes = inline_bytes + retained_heap_bytes` (compact scratch-buffer serialization for string variants).

| Scenario | `serde_map` | `simd_owned_obj` | `simd_borrowed_obj` | `atom_serde` | `atom_simd_owned` | `atom_simd_borrowed` | `atom_json_str` | `whole_json_str` |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `empty_default` | 72 B / 0.0 | 40 B / 0.0 | 40 B / 0.0 | 40 B / 0.0 | 40 B / 0.0 | 40 B / 0.0 | 40 B / 0.0 | **24 B / 0.0** |
| `hashbang` | 463 B / 4.0 | 259 B / 3.0 | 251 B / 2.0 | 431 B / 2.0 | 239 B / 2.0 | 239 B / 2.0 | 241 B / 3.0 | **58 B / 2.0** |
| `react_directives` (1) | 546 B / 5.0 | 318 B / 5.0 | 302 B / 4.0 | 506 B / 3.0 | 290 B / 4.0 | 290 B / 4.0 | 238 B / 4.0 | **63 B / 3.0** |
| `react_directives` (2) | 640 B / 6.0 | 364 B / 6.0 | 348 B / 5.0 | 600 B / 4.0 | 336 B / 5.0 | 336 B / 5.0 | 255 B / 5.0 | **80 B / 4.0** |
| `rslib_combined` | 573 B / 7.0 | 345 B / 7.0 | 321 B / 5.0 | 525 B / 4.0 | 309 B / 5.0 | 309 B / 5.0 | 259 B / 6.0 | **96 B / 14.0** |
| `esm_runtime_chunk` | 464 B / 4.0 | 260 B / 3.0 | 232 B / 1.0 | 416 B / 2.0 | 224 B / 2.0 | 220 B / 1.0 | 226 B / 2.0 | **59 B / 1.0** |
| `loader_8fields` | 2839 B / 31.0 | 1167 B / 30.0 | 1167 B / 30.0 | 2576 B / 30.0 | 1400 B / 32.0 | 1400 B / 32.0 | 845 B / 21.0 | **245 B / 3.0** |

Note: on `rslib_combined`, `whole_json_str` retains only 96 B (24 B inline + 72 B string), but performs **14 transient allocations** during the second key's parse → insert → re-serialize cycle.

## 5. Persistent Cache Codec & Pre-serialized JS Ingest (`preserve_order` + `mimalloc`)

| Scenario | Implementation | Median (ns/op) | ms / 10k | Allocs/op | Alloc B/op |
|---|---|---:|---:|---:|---:|
| `cache_serialize_rslib` | `serde_map + simd_json::to_string` (current) | 184.6 | 1.85 | 1.0 | 512.0 |
| `cache_serialize_rslib` | `serde_map + serde_json::to_string` | 121.0 | 1.21 | 1.0 | 128.0 |
| `cache_serialize_rslib` | `simd_owned_val + Writable::encode` | 178.5 | 1.78 | 1.0 | 1024.0 |
| `cache_serialize_rslib` | `atom_json_str` (clone strings, zero-codec) | 35.8 | 0.36 | 2.0 | 39.0 |
| `cache_serialize_rslib` | `whole_json_str` (clone string, zero-codec) | **13.8** | **0.14** | 1.0 | 72.0 |
| `cache_deserialize_rslib` | `serde_json::from_str -> serde_map` (current) | 423.3 | 4.23 | 8.0 | 723.0 |
| `cache_deserialize_rslib` | `simd_json::to_owned_value` (fresh buffers) | 471.2 | 4.71 | 14.0 | 1591.0 |
| `cache_deserialize_rslib` | `simd_json::to_owned_value_with_buffers` (reused) | 320.7 | 3.21 | 9.0 | 503.1 |
| `cache_deserialize_rslib` | `whole_json_str` (clone string, zero-codec) | **45.4** | **0.45** | 1.0 | 72.0 |
| `cache_serialize_loader8` | `serde_map + simd_json::to_string` (current) | 800.5 | 8.01 | 1.0 | 512.0 |
| `cache_serialize_loader8` | `serde_map + serde_json::to_string` | 574.6 | 5.75 | 1.0 | 256.0 |
| `cache_serialize_loader8` | `simd_owned_val + Writable::encode` | 541.5 | 5.42 | 1.0 | 1024.0 |
| `cache_serialize_loader8` | `atom_json_str` (clone strings, zero-codec) | 213.2 | 2.13 | 8.0 | 133.0 |
| `cache_serialize_loader8` | `whole_json_str` (clone string, zero-codec) | **23.2** | **0.23** | 1.0 | 221.0 |
| `cache_deserialize_loader8` | `serde_json::from_str -> serde_map` (current) | 2068.2 | 20.68 | 32.0 | 3203.4 |
| `cache_deserialize_loader8` | `simd_json::to_owned_value` (fresh buffers) | 1330.2 | 13.30 | 37.0 | 5214.5 |
| `cache_deserialize_loader8` | `simd_json::to_owned_value_with_buffers` (reused) | 1127.0 | 11.27 | 32.0 | 2479.9 |
| `cache_deserialize_loader8` | `whole_json_str` (clone string, zero-codec) | **65.3** | **0.65** | 1.0 | 221.0 |
| `loader_8fields_preserialized_ingest` | `serde_map` (`serde_json::from_str`) | 2072.0 | 20.72 | 32.0 | 3203.4 |
| `loader_8fields_preserialized_ingest` | `simd_owned_obj` (`simd_json` reused bufs) | 1136.6 | 11.37 | 32.0 | 2479.9 |
| `loader_8fields_preserialized_ingest` | `atom_simd_owned` (`simd_json -> AtomMap`) | 1693.7 | 16.94 | 35.0 | 3675.9 |
| `loader_8fields_preserialized_ingest` | `atom_json_str` (insert 8 pre-serialized strings) | 626.7 | 6.27 | 11.0 | 1329.0 |
| `loader_8fields_preserialized_ingest` | `whole_json_str` (store 1 JSON string directly) | **34.7** | **0.35** | 1.0 | 221.0 |

*(Note: `loader_8fields_preserialized_ingest` measures Rust-side ingestion only; JS-side `JSON.stringify` / `JSON.parse` time is separate and would only beat N-API per-property traversal on sufficiently nested JS objects.)*

## 6. Practical Decision Matrix

| Use Case | Best Choice | Why |
|---|---|---|
| **General `BuildInfoExtras` (mixed Rust plugins + JS loaders, field-by-field N-API sync)** | `atom_simd_owned` (`BuildInfoExtras<simd_json::OwnedValue>`) | Balanced winner: fast Rust reads (18–44 ns), fast multi-key writes, 41%–46% less memory than `serde_json::Value`, true semantic equality, already implements `Allocative`. |
| **`AssetInfo.extras` (`EsmLibraryPlugin` etc.)** | `simd_owned_obj` (or `simd_borrowed_obj`) | 1.87×–2.5× faster than `serde_json::Map`, -44% inline size on empty `AssetInfo` (`72 B → 40 B`), -44% to -50% retained memory. |
| **JS-heavy nested `extras` if JS sync switches to per-key `JSON.stringify` / `JSON.parse` and Rust rarely reads internals** | `atom_json_str` (`BuildInfoExtras<String>`) | Keeps per-key version tracking, cuts 8-field memory another **-40%** vs `atom_simd_owned` (`845 B` vs `1400 B`), 2.1× faster equality, zero cache JSON codec. Must compact strings on write. |
| **Write-once opaque blob (no incremental multi-key updates, no Rust field reads)** | `whole_json_str` (`Option<String>`) | Minimum memory (`24 B` empty, `245 B` for 8 fields), 13×–60× faster cache/ingest/eq, **but unsuitable** when multiple Rust plugins incrementally add keys (`2.5×–5×` slower on `rslib_combined` & overwrite). |
