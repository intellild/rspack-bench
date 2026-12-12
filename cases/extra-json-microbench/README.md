# Extra JSON Micro-benchmark (`simd-json` vs `serde_json::Value` vs JSON `String`)

Standalone Rust release micro-benchmark comparing 8 implementations across every existing `extras` write, read, merge, equality, JS pre-serialized ingest, and persistent-cache pattern in Rspack:

- **DOM containers:** `serde_json::Map<String, serde_json::Value>`, `simd_json::owned::Object`, `simd_json::borrowed::Object<'static>`
- **`BuildInfoExtras` (`AtomMap` + version tracking):** `BuildInfoExtras<serde_json::Value>`, `BuildInfoExtras<simd_json::OwnedValue>`, `BuildInfoExtras<simd_json::BorrowedValue<'static>>`
- **Serialized JSON strings:** `BuildInfoExtras<String>` (`atom_json_str`, per-key compact JSON string) and `WholeJsonExtras` (`Option<String>`, single-blob compact JSON string)

Workloads mirror Rspack's real `extras` sites:
- `HashbangParserPlugin` (`crates/rspack_plugin_rslib/src/hashbang_parser_plugin.rs`) + `get_module_hashbang`
- `ReactDirectivesParserPlugin` (`crates/rspack_plugin_rslib/src/react_directives_parser_plugin.rs`) + `get_module_directives`
- `EsmLibraryPlugin` (`AssetInfo.extras` write, `contains_key`, and `AssetInfo::merge_another_asset`)
- Empty default + `is_empty()` check (`crates/rspack_core/src/loader/loader_cache.rs`)
- Custom JS-loader 8-field nested payload (`unknown_to_json_value` write, equality check, full walk, and pre-serialized JSON string ingest)
- Persistent cache JSON serialize/deserialize (`crates/rspack_cacheable/src/with/as_preset/serde_json.rs`)

Both Rspack's actual workspace-unified feature set (`serde_json/preserve_order`) and a control build without `preserve_order` (`BTreeMap`) are benchmarked, with `mimalloc` for timing (15 interleaved rotated rounds per scenario, `BATCH = 10,000`) and a counting `System` allocator for exact allocation counts and retained heap bytes.

## Run

```bash
pnpm bench:extra-json-microbench
```

Outputs are written to the ignored `results/extra-json-microbench/` directory, and the Rust build target directory is isolated in `results/extra-json-microbench-target/`.

## Recorded Results

- [Release report (`release-20261212`)](results/release-20261212/report.md)
- Raw JSON data:
  - [preserve_order-mimalloc.json](results/release-20261212/preserve_order-mimalloc.json)
  - [preserve_order-counting.json](results/release-20261212/preserve_order-counting.json)
  - [btree-mimalloc.json](results/release-20261212/btree-mimalloc.json)
  - [btree-counting.json](results/release-20261212/btree-counting.json)
  - [metadata.json](results/release-20261212/metadata.json)
