mod alloc_tracker;
mod atom;

use std::{borrow::Cow, cell::RefCell, hint::black_box, mem::size_of, time::Instant};

use serde::{Deserialize, Serialize};
use simd_json::{
  BorrowedValue, Buffers, OwnedValue, StaticNode,
  prelude::{ValueAsArray, ValueAsMutObject, ValueAsObject, ValueAsScalar, Writable},
};

use crate::atom::{Atom, BuildInfoExtras};

thread_local! {
  static SIMD_SCRATCH: RefCell<(Buffers, Vec<u8>, Vec<u8>)> =
    RefCell::new((Buffers::default(), Vec::with_capacity(512), Vec::with_capacity(512)));
}

/// Serializes into a reused thread-local buffer and clones an exact-sized `String`,
/// avoiding the 128 B (`serde_json::to_string`) / 1024 B (`simd_json::Writable::encode`)
/// over-allocation slack when storing JSON strings long-term.
#[inline]
fn to_compact_json_string<T: Serialize + ?Sized>(value: &T) -> String {
  SIMD_SCRATCH.with(|cell| {
    let mut guard = cell.borrow_mut();
    let (_, _, out) = &mut *guard;
    out.clear();
    serde_json::to_writer(&mut *out, value).unwrap();
    // serde_json always emits valid UTF-8.
    unsafe { std::str::from_utf8_unchecked(out) }.to_owned()
  })
}

const BATCH: usize = 10_000;
const WARMUP_ROUNDS: usize = 3;
const MEASURED_ROUNDS: usize = 15;
const TARGET_SLOT_NS: f64 = 8_000_000.0; // ~8ms per impl slot -> ~50ms per paired 6-impl round
const ESM_RUNTIME_CHUNK_KEY: &str = "rspack_esm_runtime_chunk";

#[derive(Debug, Serialize)]
struct TypeSizeRow {
  type_name: &'static str,
  bytes: usize,
}

#[derive(Debug, Serialize)]
struct TimingStats {
  median_ns_per_op: f64,
  mean_ns_per_op: f64,
  min_ns_per_op: f64,
  max_ns_per_op: f64,
  iqr_ns_per_op: f64,
  cv_pct: f64,
  median_ms_per_10k: f64,
  rounds_ms_per_10k: Vec<f64>,
}

#[derive(Debug, Serialize)]
struct AllocStats {
  allocs_per_op: f64,
  reallocs_per_op: f64,
  alloc_bytes_per_op: f64,
  retained_heap_bytes_per_op: f64,
  inline_bytes_per_op: usize,
  retained_total_bytes_per_op: f64,
}

#[derive(Debug, Serialize)]
struct BenchRow {
  scenario: &'static str,
  implementation: &'static str,
  batch: usize,
  timing: Option<TimingStats>,
  alloc: Option<AllocStats>,
}

#[derive(Debug, Serialize)]
struct FullReport {
  allocator: &'static str,
  serde_preserve_order: bool,
  batch: usize,
  warmup_rounds: usize,
  measured_rounds: usize,
  interleaved_rotated: bool,
  type_sizes: Vec<TypeSizeRow>,
  benchmarks: Vec<BenchRow>,
  cache_benchmarks: Vec<BenchRow>,
}

fn summarize_rounds(rounds_ns: &[f64]) -> TimingStats {
  let mut sorted = rounds_ns.to_vec();
  sorted.sort_by(|a, b| a.total_cmp(b));
  let n = sorted.len();
  let median_total_ns = if n % 2 == 1 {
    sorted[n / 2]
  } else {
    (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0
  };
  let q1 = sorted[n / 4];
  let q3 = sorted[(3 * n) / 4];
  let mean_total_ns = sorted.iter().sum::<f64>() / n as f64;
  let variance = sorted
    .iter()
    .map(|x| {
      let d = x - mean_total_ns;
      d * d
    })
    .sum::<f64>()
    / n as f64;
  let std_dev = variance.sqrt();
  let cv_pct = if mean_total_ns > 0.0 {
    (std_dev / mean_total_ns) * 100.0
  } else {
    0.0
  };

  let b = BATCH as f64;
  TimingStats {
    median_ns_per_op: median_total_ns / b,
    mean_ns_per_op: mean_total_ns / b,
    min_ns_per_op: sorted[0] / b,
    max_ns_per_op: sorted[n - 1] / b,
    iqr_ns_per_op: (q3 - q1) / b,
    cv_pct,
    median_ms_per_10k: median_total_ns / 1_000_000.0,
    rounds_ms_per_10k: rounds_ns.iter().map(|ns| ns / 1_000_000.0).collect(),
  }
}

fn warmup_cpu_frequency() {
  if alloc_tracker::IS_COUNTING {
    return;
  }
  let start = Instant::now();
  let mut acc: u64 = 0x1234_5678_9abc_def0;
  while start.elapsed().as_millis() < 500 {
    for _ in 0..10_000 {
      acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
    }
  }
  black_box(acc);
}

struct InterleavedEntry {
  implementation: &'static str,
  run_once: Box<dyn FnMut() -> f64>,
  measure_alloc: Option<Box<dyn FnMut() -> AllocStats>>,
}

/// Runs all implementations for a single scenario interleaved in every round,
/// rotating the starting offset (`round % k`) to eliminate host drift and order bias.
fn run_interleaved_scenario(
  rows: &mut Vec<BenchRow>,
  scenario: &'static str,
  mut entries: Vec<InterleavedEntry>,
) {
  let k = entries.len();

  if alloc_tracker::IS_COUNTING {
    for entry in &mut entries {
      let alloc = entry.measure_alloc.as_mut().map(|f| f());
      rows.push(BenchRow {
        scenario,
        implementation: entry.implementation,
        batch: BATCH,
        timing: None,
        alloc,
      });
    }
    return;
  }

  // Probe once per implementation and pick a shared repetition count so fast slots
  // do enough work without making slow slots run for tens of seconds.
  let mut probe_min_ns = f64::MAX;
  let mut probe_max_ns = 1.0f64;
  for entry in &mut entries {
    let ns = (entry.run_once)().max(1.0);
    if ns < probe_min_ns {
      probe_min_ns = ns;
    }
    if ns > probe_max_ns {
      probe_max_ns = ns;
    }
  }
  let max_reps = ((35_000_000.0 / probe_max_ns).floor() as usize).clamp(1, 120);
  let reps = ((TARGET_SLOT_NS / probe_min_ns).ceil() as usize).clamp(1, max_reps);

  for r in 0..WARMUP_ROUNDS {
    for offset in 0..k {
      let idx = (r + offset) % k;
      for _ in 0..reps {
        black_box((entries[idx].run_once)());
      }
    }
  }

  let mut per_impl_rounds: Vec<Vec<f64>> = (0..k)
    .map(|_| Vec::with_capacity(MEASURED_ROUNDS))
    .collect();

  for r in 0..MEASURED_ROUNDS {
    for offset in 0..k {
      let idx = (r + offset) % k;
      let mut total_ns = 0.0;
      for _ in 0..reps {
        total_ns += (entries[idx].run_once)();
      }
      per_impl_rounds[idx].push(total_ns / reps as f64);
    }
  }

  for (idx, entry) in entries.iter().enumerate() {
    rows.push(BenchRow {
      scenario,
      implementation: entry.implementation,
      batch: BATCH,
      timing: Some(summarize_rounds(&per_impl_rounds[idx])),
      alloc: None,
    });
  }
}

/// Trait abstracting the 6 extras container/value variants so every benchmark runs
/// identical logic without code duplication.
trait ExtrasContainer: Default + 'static {
  const NAME: &'static str;

  fn is_empty_c(&self) -> bool;

  // HashbangParserPlugin: format!("#!{raw}") -> insert "hashbang"
  fn write_hashbang(&mut self, raw: &str);
  fn read_hashbang(&self) -> Option<String>;

  // ReactDirectivesParserPlugin: directives -> Vec<Value::String(format!("\"{d}\""))> -> insert "react_directives"
  fn write_directives(&mut self, directives: &[&str]);
  fn read_directives(&self) -> Option<Vec<String>>;

  // EsmLibraryPlugin: insert("rspack_esm_runtime_chunk", "true") / contains_key / extend
  fn write_esm_runtime_chunk(&mut self);
  fn has_esm_runtime_chunk(&self) -> bool;
  fn merge_from(&mut self, other: Self);

  // Custom 8-field JS loader (all strings owned, matching N-API unknown_to_json_value)
  fn write_loader_8fields(&mut self, idx: usize);
  fn eq_all_entries(&self, other: &Self) -> bool;
  fn walk_all_entries(&self) -> usize;
}

fn walk_serde_value(v: &serde_json::Value) -> usize {
  match v {
    serde_json::Value::Null => 1,
    serde_json::Value::Bool(b) => usize::from(*b),
    serde_json::Value::Number(n) => n.as_u64().unwrap_or(0) as usize,
    serde_json::Value::String(s) => s.len(),
    serde_json::Value::Array(arr) => arr.iter().map(walk_serde_value).sum(),
    serde_json::Value::Object(map) => map
      .iter()
      .map(|(k, val)| k.len() + walk_serde_value(val))
      .sum(),
  }
}

fn walk_simd_owned(v: &OwnedValue) -> usize {
  match v {
    OwnedValue::Static(StaticNode::Null) => 1,
    OwnedValue::Static(StaticNode::Bool(b)) => usize::from(*b),
    OwnedValue::Static(StaticNode::I64(i)) => *i as usize,
    OwnedValue::Static(StaticNode::U64(u)) => *u as usize,
    OwnedValue::Static(StaticNode::F64(f)) => *f as usize,
    OwnedValue::String(s) => s.len(),
    OwnedValue::Array(arr) => arr.iter().map(walk_simd_owned).sum(),
    OwnedValue::Object(map) => map
      .iter()
      .map(|(k, val)| k.len() + walk_simd_owned(val))
      .sum(),
  }
}

fn walk_simd_borrowed(v: &BorrowedValue<'static>) -> usize {
  match v {
    BorrowedValue::Static(StaticNode::Null) => 1,
    BorrowedValue::Static(StaticNode::Bool(b)) => usize::from(*b),
    BorrowedValue::Static(StaticNode::I64(i)) => *i as usize,
    BorrowedValue::Static(StaticNode::U64(u)) => *u as usize,
    BorrowedValue::Static(StaticNode::F64(f)) => *f as usize,
    BorrowedValue::String(s) => s.len(),
    BorrowedValue::Array(arr) => arr.iter().map(walk_simd_borrowed).sum(),
    BorrowedValue::Object(map) => map
      .iter()
      .map(|(k, val)| k.len() + walk_simd_borrowed(val))
      .sum(),
  }
}

fn build_loader_8fields_serde(idx: usize) -> [(String, serde_json::Value); 8] {
  let mut nested = serde_json::Map::new();
  nested.insert("a".to_string(), serde_json::Value::from(idx as u64));
  nested.insert("b".to_string(), serde_json::Value::String("ok".to_string()));

  let mut meta = serde_json::Map::new();
  meta.insert(
    "group".to_string(),
    serde_json::Value::from((idx % 16) as u64),
  );
  meta.insert("version".to_string(), serde_json::Value::from(1u64));
  meta.insert("nested".to_string(), serde_json::Value::Object(nested));

  [
    (
      "sourceId".to_string(),
      serde_json::Value::String(format!("mod-{idx:06}")),
    ),
    (
      "tag".to_string(),
      serde_json::Value::String("bench".to_string()),
    ),
    ("order".to_string(), serde_json::Value::from(idx as u64)),
    ("enabled".to_string(), serde_json::Value::Bool(idx % 2 == 0)),
    (
      "tags".to_string(),
      serde_json::Value::Array(vec![
        serde_json::Value::String("a".to_string()),
        serde_json::Value::String("b".to_string()),
        serde_json::Value::String(format!("g{}", idx % 16)),
      ]),
    ),
    ("meta".to_string(), serde_json::Value::Object(meta)),
    (
      "hashbang".to_string(),
      serde_json::Value::String("#!/usr/bin/env node".to_string()),
    ),
    (
      "react_directives".to_string(),
      serde_json::Value::Array(vec![serde_json::Value::String(
        "\"use client\"".to_string(),
      )]),
    ),
  ]
}

fn build_loader_8fields_simd_owned(idx: usize) -> [(String, OwnedValue); 8] {
  let mut nested = simd_json::owned::Object::new();
  nested.insert("a".to_string(), OwnedValue::from(idx as u64));
  nested.insert("b".to_string(), OwnedValue::String("ok".to_string()));

  let mut meta = simd_json::owned::Object::new();
  meta.insert("group".to_string(), OwnedValue::from((idx % 16) as u64));
  meta.insert("version".to_string(), OwnedValue::from(1u64));
  meta.insert("nested".to_string(), OwnedValue::Object(Box::new(nested)));

  [
    (
      "sourceId".to_string(),
      OwnedValue::String(format!("mod-{idx:06}")),
    ),
    ("tag".to_string(), OwnedValue::String("bench".to_string())),
    ("order".to_string(), OwnedValue::from(idx as u64)),
    (
      "enabled".to_string(),
      OwnedValue::Static(StaticNode::Bool(idx % 2 == 0)),
    ),
    (
      "tags".to_string(),
      OwnedValue::Array(Box::new(vec![
        OwnedValue::String("a".to_string()),
        OwnedValue::String("b".to_string()),
        OwnedValue::String(format!("g{}", idx % 16)),
      ])),
    ),
    ("meta".to_string(), OwnedValue::Object(Box::new(meta))),
    (
      "hashbang".to_string(),
      OwnedValue::String("#!/usr/bin/env node".to_string()),
    ),
    (
      "react_directives".to_string(),
      OwnedValue::Array(Box::new(vec![OwnedValue::String(
        "\"use client\"".to_string(),
      )])),
    ),
  ]
}

fn build_loader_8fields_simd_borrowed(idx: usize) -> [(String, BorrowedValue<'static>); 8] {
  let mut nested = simd_json::borrowed::Object::new();
  nested.insert(Cow::Owned("a".to_string()), BorrowedValue::from(idx as u64));
  nested.insert(
    Cow::Owned("b".to_string()),
    BorrowedValue::String(Cow::Owned("ok".to_string())),
  );

  let mut meta = simd_json::borrowed::Object::new();
  meta.insert(
    Cow::Owned("group".to_string()),
    BorrowedValue::from((idx % 16) as u64),
  );
  meta.insert(Cow::Owned("version".to_string()), BorrowedValue::from(1u64));
  meta.insert(
    Cow::Owned("nested".to_string()),
    BorrowedValue::Object(Box::new(nested)),
  );

  [
    (
      "sourceId".to_string(),
      BorrowedValue::String(Cow::Owned(format!("mod-{idx:06}"))),
    ),
    (
      "tag".to_string(),
      BorrowedValue::String(Cow::Owned("bench".to_string())),
    ),
    ("order".to_string(), BorrowedValue::from(idx as u64)),
    (
      "enabled".to_string(),
      BorrowedValue::Static(StaticNode::Bool(idx % 2 == 0)),
    ),
    (
      "tags".to_string(),
      BorrowedValue::Array(Box::new(vec![
        BorrowedValue::String(Cow::Owned("a".to_string())),
        BorrowedValue::String(Cow::Owned("b".to_string())),
        BorrowedValue::String(Cow::Owned(format!("g{}", idx % 16))),
      ])),
    ),
    ("meta".to_string(), BorrowedValue::Object(Box::new(meta))),
    (
      "hashbang".to_string(),
      BorrowedValue::String(Cow::Owned("#!/usr/bin/env node".to_string())),
    ),
    (
      "react_directives".to_string(),
      BorrowedValue::Array(Box::new(vec![BorrowedValue::String(Cow::Owned(
        "\"use client\"".to_string(),
      ))])),
    ),
  ]
}

// 1. serde_json::Map<String, serde_json::Value>
impl ExtrasContainer for serde_json::Map<String, serde_json::Value> {
  const NAME: &'static str = "serde_map";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert(
      "hashbang".to_string(),
      serde_json::Value::String(normalized),
    );
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| serde_json::Value::String(format!("\"{d}\"")))
      .collect();
    self.insert(
      "react_directives".to_string(),
      serde_json::Value::Array(values),
    );
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY.into(), "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    self.extend(other);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_serde(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self == other
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.len() + walk_serde_value(v))
      .sum()
  }
}

// 2. simd_json::owned::Object
impl ExtrasContainer for simd_json::owned::Object {
  const NAME: &'static str = "simd_owned_obj";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert("hashbang".to_string(), OwnedValue::String(normalized));
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| OwnedValue::String(format!("\"{d}\"")))
      .collect();
    self.insert(
      "react_directives".to_string(),
      OwnedValue::Array(Box::new(values)),
    );
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY.into(), "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    for (k, v) in other {
      self.insert(k, v);
    }
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_simd_owned(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self == other
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.len() + walk_simd_owned(v))
      .sum()
  }
}

// 3. simd_json::borrowed::Object<'static>
impl ExtrasContainer for simd_json::borrowed::Object<'static> {
  const NAME: &'static str = "simd_borrowed_obj";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert(
      Cow::Borrowed("hashbang"),
      BorrowedValue::String(Cow::Owned(normalized)),
    );
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| BorrowedValue::String(Cow::Owned(format!("\"{d}\""))))
      .collect();
    self.insert(
      Cow::Borrowed("react_directives"),
      BorrowedValue::Array(Box::new(values)),
    );
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(Cow::Borrowed(ESM_RUNTIME_CHUNK_KEY), "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    for (k, v) in other {
      self.insert(k, v);
    }
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_simd_borrowed(idx) {
      self.insert(Cow::Owned(k), v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self == other
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.len() + walk_simd_borrowed(v))
      .sum()
  }
}

// 4. BuildInfoExtras<serde_json::Value>
impl ExtrasContainer for BuildInfoExtras<serde_json::Value> {
  const NAME: &'static str = "atom_serde";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert("hashbang", serde_json::Value::String(normalized));
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| serde_json::Value::String(format!("\"{d}\"")))
      .collect();
    self.insert("react_directives", serde_json::Value::Array(values));
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY, "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    self.extend_from(other);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_serde(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self.len() == other.len()
      && self
        .iter()
        .all(|(k, v)| other.get(k).is_some_and(|ov| ov == v))
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.as_str().len() + walk_serde_value(v))
      .sum()
  }
}

// 5. BuildInfoExtras<simd_json::OwnedValue>
impl ExtrasContainer for BuildInfoExtras<OwnedValue> {
  const NAME: &'static str = "atom_simd_owned";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert("hashbang", OwnedValue::String(normalized));
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| OwnedValue::String(format!("\"{d}\"")))
      .collect();
    self.insert("react_directives", OwnedValue::Array(Box::new(values)));
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY, "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    self.extend_from(other);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_simd_owned(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self.len() == other.len()
      && self
        .iter()
        .all(|(k, v)| other.get(k).is_some_and(|ov| ov == v))
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.as_str().len() + walk_simd_owned(v))
      .sum()
  }
}

// 6. BuildInfoExtras<simd_json::BorrowedValue<'static>>
impl ExtrasContainer for BuildInfoExtras<BorrowedValue<'static>> {
  const NAME: &'static str = "atom_simd_borrowed";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.insert("hashbang", BorrowedValue::String(Cow::Owned(normalized)));
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|v| v.as_str())
      .map(|s| s.to_string())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<_> = directives
      .iter()
      .map(|d| BorrowedValue::String(Cow::Owned(format!("\"{d}\""))))
      .collect();
    self.insert("react_directives", BorrowedValue::Array(Box::new(values)));
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|v| v.as_array())
      .map(|arr| {
        arr
          .iter()
          .filter_map(|v| v.as_str().map(|s| s.to_string()))
          .collect()
      })
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY, "true".into());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    self.extend_from(other);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_simd_borrowed(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self.len() == other.len()
      && self
        .iter()
        .all(|(k, v)| other.get(k).is_some_and(|ov| ov == v))
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.as_str().len() + walk_simd_borrowed(v))
      .sum()
  }
}

#[derive(Serialize)]
struct LoaderNestedRef<'a> {
  a: u64,
  b: &'a str,
}

#[derive(Serialize)]
struct LoaderMetaRef<'a> {
  group: u64,
  version: u64,
  nested: LoaderNestedRef<'a>,
}

#[derive(Serialize)]
struct Loader8Payload<'a> {
  #[serde(rename = "sourceId")]
  source_id: String,
  tag: &'a str,
  order: u64,
  enabled: bool,
  tags: [&'a str; 3],
  meta: LoaderMetaRef<'a>,
  hashbang: &'a str,
  react_directives: [&'a str; 1],
}

#[derive(Deserialize)]
struct HashbangOnly {
  hashbang: Option<String>,
}

#[derive(Deserialize)]
struct DirectivesOnly {
  react_directives: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct EsmRuntimeOnly {
  rspack_esm_runtime_chunk: Option<serde::de::IgnoredAny>,
}

fn walk_json_str_with_simd(json: &str) -> usize {
  SIMD_SCRATCH.with(|cell| {
    let mut guard = cell.borrow_mut();
    let (bufs, scratch, _) = &mut *guard;
    scratch.clear();
    scratch.extend_from_slice(json.as_bytes());
    match simd_json::to_borrowed_value_with_buffers(scratch, bufs) {
      Ok(val) => walk_simd_borrowed_any(&val),
      Err(_) => 0,
    }
  })
}

fn walk_simd_borrowed_any(v: &BorrowedValue<'_>) -> usize {
  match v {
    BorrowedValue::Static(StaticNode::Null) => 1,
    BorrowedValue::Static(StaticNode::Bool(b)) => usize::from(*b),
    BorrowedValue::Static(StaticNode::I64(i)) => *i as usize,
    BorrowedValue::Static(StaticNode::U64(u)) => *u as usize,
    BorrowedValue::Static(StaticNode::F64(f)) => *f as usize,
    BorrowedValue::String(s) => s.len(),
    BorrowedValue::Array(arr) => arr.iter().map(walk_simd_borrowed_any).sum(),
    BorrowedValue::Object(map) => map
      .iter()
      .map(|(k, val)| k.len() + walk_simd_borrowed_any(val))
      .sum(),
  }
}

fn build_loader_8fields_json_strs(idx: usize) -> [(String, String); 8] {
  let g_tag = format!("g{}", idx % 16);
  let meta = LoaderMetaRef {
    group: (idx % 16) as u64,
    version: 1,
    nested: LoaderNestedRef {
      a: idx as u64,
      b: "ok",
    },
  };
  let tags = ["a", "b", g_tag.as_str()];
  [
    (
      "sourceId".to_string(),
      to_compact_json_string(&format!("mod-{idx:06}")),
    ),
    ("tag".to_string(), to_compact_json_string("bench")),
    ("order".to_string(), to_compact_json_string(&(idx as u64))),
    (
      "enabled".to_string(),
      to_compact_json_string(&(idx % 2 == 0)),
    ),
    ("tags".to_string(), to_compact_json_string(&tags)),
    ("meta".to_string(), to_compact_json_string(&meta)),
    (
      "hashbang".to_string(),
      to_compact_json_string("#!/usr/bin/env node"),
    ),
    (
      "react_directives".to_string(),
      to_compact_json_string(&["\"use client\""]),
    ),
  ]
}

// 7. BuildInfoExtras<String> (per-key serialized JSON String in AtomMap)
impl ExtrasContainer for BuildInfoExtras<String> {
  const NAME: &'static str = "atom_json_str";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.is_empty()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    let json = to_compact_json_string(&normalized);
    self.insert("hashbang", json);
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    self
      .get("hashbang")
      .and_then(|s| serde_json::from_str::<String>(s).ok())
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<String> = directives.iter().map(|d| format!("\"{d}\"")).collect();
    let json = to_compact_json_string(&values);
    self.insert("react_directives", json);
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    self
      .get("react_directives")
      .and_then(|s| serde_json::from_str::<Vec<String>>(s).ok())
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.insert(ESM_RUNTIME_CHUNK_KEY, "\"true\"".to_string());
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    self.contains_key(ESM_RUNTIME_CHUNK_KEY)
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    self.extend_from(other);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    for (k, v) in build_loader_8fields_json_strs(idx) {
      self.insert(k, v);
    }
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self.len() == other.len()
      && self
        .iter()
        .all(|(k, v)| other.get(k).is_some_and(|ov| ov == v))
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    self
      .iter()
      .map(|(k, v)| k.as_str().len() + walk_json_str_with_simd(v))
      .sum()
  }
}

// 8. WholeJsonExtras (Option<String> storing the entire extras object as one JSON string)
#[derive(Default, Debug, PartialEq, Eq)]
struct WholeJsonExtras(Option<String>);

impl WholeJsonExtras {
  #[inline]
  fn upsert_single_key<T: Serialize>(&mut self, key: &str, value: &T, to_owned: impl FnOnce() -> OwnedValue) {
    match &self.0 {
      None => {
        let s = SIMD_SCRATCH.with(|cell| {
          let mut guard = cell.borrow_mut();
          let (_, _, out) = &mut *guard;
          out.clear();
          out.extend_from_slice(b"{\"");
          out.extend_from_slice(key.as_bytes());
          out.extend_from_slice(b"\":");
          serde_json::to_writer(&mut *out, value).unwrap();
          out.push(b'}');
          unsafe { std::str::from_utf8_unchecked(out) }.to_owned()
        });
        self.0 = Some(s);
      }
      Some(existing) => {
        let updated = SIMD_SCRATCH.with(|cell| {
          let mut guard = cell.borrow_mut();
          let (bufs, scratch, out) = &mut *guard;
          scratch.clear();
          scratch.extend_from_slice(existing.as_bytes());
          let mut dom = simd_json::to_owned_value_with_buffers(scratch, bufs).unwrap();
          if let Some(obj) = dom.as_object_mut() {
            obj.insert(key.to_string(), to_owned());
          }
          out.clear();
          dom.write(&mut *out).unwrap();
          unsafe { std::str::from_utf8_unchecked(out) }.to_owned()
        });
        self.0 = Some(updated);
      }
    }
  }
}

impl ExtrasContainer for WholeJsonExtras {
  const NAME: &'static str = "whole_json_str";

  #[inline]
  fn is_empty_c(&self) -> bool {
    self.0.is_none()
  }

  #[inline]
  fn write_hashbang(&mut self, raw: &str) {
    let normalized = format!("#!{raw}");
    self.upsert_single_key("hashbang", &normalized, || OwnedValue::String(normalized.clone()));
  }

  #[inline]
  fn read_hashbang(&self) -> Option<String> {
    let s = self.0.as_deref()?;
    serde_json::from_str::<HashbangOnly>(s).ok()?.hashbang
  }

  #[inline]
  fn write_directives(&mut self, directives: &[&str]) {
    let values: Vec<String> = directives.iter().map(|d| format!("\"{d}\"")).collect();
    self.upsert_single_key("react_directives", &values, || {
      OwnedValue::Array(Box::new(
        values.iter().cloned().map(OwnedValue::String).collect(),
      ))
    });
  }

  #[inline]
  fn read_directives(&self) -> Option<Vec<String>> {
    let s = self.0.as_deref()?;
    serde_json::from_str::<DirectivesOnly>(s).ok()?.react_directives
  }

  #[inline]
  fn write_esm_runtime_chunk(&mut self) {
    self.upsert_single_key(ESM_RUNTIME_CHUNK_KEY, &"true", || OwnedValue::from("true"));
  }

  #[inline]
  fn has_esm_runtime_chunk(&self) -> bool {
    let Some(s) = self.0.as_deref() else {
      return false;
    };
    serde_json::from_str::<EsmRuntimeOnly>(s)
      .ok()
      .is_some_and(|r| r.rspack_esm_runtime_chunk.is_some())
  }

  #[inline]
  fn merge_from(&mut self, other: Self) {
    let Some(rhs) = other.0 else {
      return;
    };
    if self.0.is_none() {
      self.0 = Some(rhs);
      return;
    }
    let lhs = self.0.as_deref().unwrap();
    let merged = SIMD_SCRATCH.with(|cell| {
      let mut guard = cell.borrow_mut();
      let (bufs, scratch, out) = &mut *guard;
      scratch.clear();
      scratch.extend_from_slice(lhs.as_bytes());
      let mut dom_l = simd_json::to_owned_value_with_buffers(scratch, bufs).unwrap();
      scratch.clear();
      scratch.extend_from_slice(rhs.as_bytes());
      let dom_r = simd_json::to_owned_value_with_buffers(scratch, bufs).unwrap();
      if let (Some(ol), OwnedValue::Object(or_)) = (dom_l.as_object_mut(), dom_r) {
        for (k, v) in *or_ {
          ol.insert(k, v);
        }
      }
      out.clear();
      dom_l.write(&mut *out).unwrap();
      unsafe { std::str::from_utf8_unchecked(out) }.to_owned()
    });
    self.0 = Some(merged);
  }

  #[inline]
  fn write_loader_8fields(&mut self, idx: usize) {
    let g_tag = format!("g{}", idx % 16);
    let payload = Loader8Payload {
      source_id: format!("mod-{idx:06}"),
      tag: "bench",
      order: idx as u64,
      enabled: idx % 2 == 0,
      tags: ["a", "b", g_tag.as_str()],
      meta: LoaderMetaRef {
        group: (idx % 16) as u64,
        version: 1,
        nested: LoaderNestedRef {
          a: idx as u64,
          b: "ok",
        },
      },
      hashbang: "#!/usr/bin/env node",
      react_directives: ["\"use client\""],
    };
    self.0 = Some(to_compact_json_string(&payload));
  }

  #[inline]
  fn eq_all_entries(&self, other: &Self) -> bool {
    self.0 == other.0
  }

  #[inline]
  fn walk_all_entries(&self) -> usize {
    match self.0.as_deref() {
      Some(s) => walk_json_str_with_simd(s),
      None => 0,
    }
  }
}

fn measure_alloc_retained<C: ExtrasContainer, F>(mut populate: F) -> AllocStats
where
  F: FnMut(&mut C, usize),
{
  let mut items: Vec<C> = Vec::with_capacity(BATCH);
  // Warm up global hstr interner / static lazy state before counting.
  {
    let mut probe = C::default();
    populate(&mut probe, 0);
    black_box(&probe);
  }
  alloc_tracker::reset();
  for i in 0..BATCH {
    let mut c = C::default();
    populate(&mut c, i);
    items.push(c);
  }
  let snap = alloc_tracker::snapshot();
  black_box(&items);
  drop(items);
  let b = BATCH as f64;
  let inline_bytes = size_of::<C>();
  let retained_heap = snap.live_bytes as f64 / b;
  AllocStats {
    allocs_per_op: snap.allocs as f64 / b,
    reallocs_per_op: snap.reallocs as f64 / b,
    alloc_bytes_per_op: snap.alloc_bytes as f64 / b,
    retained_heap_bytes_per_op: retained_heap,
    inline_bytes_per_op: inline_bytes,
    retained_total_bytes_per_op: inline_bytes as f64 + retained_heap,
  }
}

macro_rules! for_all_containers {
  ($builder:ident) => {
    vec![
      $builder::<serde_json::Map<String, serde_json::Value>>(),
      $builder::<simd_json::owned::Object>(),
      $builder::<simd_json::borrowed::Object<'static>>(),
      $builder::<BuildInfoExtras<serde_json::Value>>(),
      $builder::<BuildInfoExtras<OwnedValue>>(),
      $builder::<BuildInfoExtras<BorrowedValue<'static>>>(),
      $builder::<BuildInfoExtras<String>>(),
      $builder::<WholeJsonExtras>(),
    ]
  };
}

fn entry_empty_default<C: ExtrasContainer>() -> InterleavedEntry {
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(|| {
      let start = Instant::now();
      let mut empty_count = 0usize;
      let mut items = Vec::with_capacity(BATCH);
      for _ in 0..BATCH {
        let c = C::default();
        if c.is_empty_c() {
          empty_count += 1;
        }
        items.push(c);
      }
      black_box(empty_count);
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: Some(Box::new(|| measure_alloc_retained::<C, _>(|_, _| {}))),
  }
}

fn entry_hashbang_write<C: ExtrasContainer>() -> InterleavedEntry {
  let raw = black_box("/usr/bin/env node");
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let mut items: Vec<C> = (0..BATCH).map(|_| C::default()).collect();
      let start = Instant::now();
      for item in &mut items {
        item.write_hashbang(raw);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      drop(black_box(items));
      elapsed
    }),
    measure_alloc: Some(Box::new(move || {
      measure_alloc_retained::<C, _>(|c, _| c.write_hashbang(raw))
    })),
  }
}

fn entry_hashbang_lifecycle<C: ExtrasContainer>() -> InterleavedEntry {
  let raw = black_box("/usr/bin/env node");
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut items = Vec::with_capacity(BATCH);
      for _ in 0..BATCH {
        let mut c = C::default();
        c.write_hashbang(raw);
        items.push(c);
      }
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_hashbang_read<C: ExtrasContainer>() -> InterleavedEntry {
  let raw = black_box("/usr/bin/env node");
  let items: Vec<C> = if alloc_tracker::IS_COUNTING {
    Vec::new()
  } else {
    (0..BATCH)
      .map(|_| {
        let mut c = C::default();
        c.write_hashbang(raw);
        c
      })
      .collect()
  };
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut sum = 0usize;
      for item in &items {
        if let Some(hb) = item.read_hashbang() {
          sum += hb.len();
        }
      }
      black_box(sum);
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_directives_1_write<C: ExtrasContainer>() -> InterleavedEntry {
  let dirs: [&str; 1] = black_box(["use client"]);
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let mut items: Vec<C> = (0..BATCH).map(|_| C::default()).collect();
      let start = Instant::now();
      for item in &mut items {
        item.write_directives(&dirs);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      drop(black_box(items));
      elapsed
    }),
    measure_alloc: Some(Box::new(move || {
      measure_alloc_retained::<C, _>(|c, _| c.write_directives(&dirs))
    })),
  }
}

fn entry_directives_1_lifecycle<C: ExtrasContainer>() -> InterleavedEntry {
  let dirs: [&str; 1] = black_box(["use client"]);
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut items = Vec::with_capacity(BATCH);
      for _ in 0..BATCH {
        let mut c = C::default();
        c.write_directives(&dirs);
        items.push(c);
      }
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_directives_2_write<C: ExtrasContainer>() -> InterleavedEntry {
  let dirs: [&str; 2] = black_box(["use client", "use strict"]);
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let mut items: Vec<C> = (0..BATCH).map(|_| C::default()).collect();
      let start = Instant::now();
      for item in &mut items {
        item.write_directives(&dirs);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      drop(black_box(items));
      elapsed
    }),
    measure_alloc: Some(Box::new(move || {
      measure_alloc_retained::<C, _>(|c, _| c.write_directives(&dirs))
    })),
  }
}

fn entry_directives_1_read<C: ExtrasContainer>() -> InterleavedEntry {
  let dirs: [&str; 1] = black_box(["use client"]);
  let items: Vec<C> = if alloc_tracker::IS_COUNTING {
    Vec::new()
  } else {
    (0..BATCH)
      .map(|_| {
        let mut c = C::default();
        c.write_directives(&dirs);
        c
      })
      .collect()
  };
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut sum = 0usize;
      for item in &items {
        if let Some(d) = item.read_directives() {
          sum += d.len();
        }
      }
      black_box(sum);
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_rslib_combined<C: ExtrasContainer>() -> InterleavedEntry {
  let raw = black_box("/usr/bin/env node");
  let dirs: [&str; 1] = black_box(["use client"]);
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut sum = 0usize;
      let mut items = Vec::with_capacity(BATCH);
      for _ in 0..BATCH {
        let mut c = C::default();
        c.write_hashbang(raw);
        c.write_directives(&dirs);
        items.push(c);
      }
      for item in &items {
        if let Some(hb) = item.read_hashbang() {
          sum += hb.len();
        }
        if let Some(d) = item.read_directives() {
          sum += d.len();
        }
      }
      black_box(sum);
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: Some(Box::new(move || {
      measure_alloc_retained::<C, _>(|c, _| {
        c.write_hashbang(raw);
        c.write_directives(&dirs);
      })
    })),
  }
}

fn entry_rslib_unchanged_overwrite<C: ExtrasContainer>() -> InterleavedEntry {
  let raw = black_box("/usr/bin/env node");
  let dirs: [&str; 1] = black_box(["use client"]);
  let mut items: Vec<C> = if alloc_tracker::IS_COUNTING {
    Vec::new()
  } else {
    (0..BATCH)
      .map(|_| {
        let mut c = C::default();
        c.write_hashbang(raw);
        c.write_directives(&dirs);
        c
      })
      .collect()
  };
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      for item in &mut items {
        item.write_hashbang(raw);
        item.write_directives(&dirs);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      black_box(&items);
      elapsed
    }),
    measure_alloc: None,
  }
}

fn entry_esm_runtime_chunk<C: ExtrasContainer>() -> InterleavedEntry {
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(|| {
      let start = Instant::now();
      let mut hits = 0usize;
      let mut items = Vec::with_capacity(BATCH);
      for _ in 0..BATCH {
        let mut c = C::default();
        c.write_esm_runtime_chunk();
        items.push(c);
      }
      for item in &items {
        if item.has_esm_runtime_chunk() {
          hits += 1;
        }
      }
      black_box(hits);
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: Some(Box::new(|| {
      measure_alloc_retained::<C, _>(|c, _| c.write_esm_runtime_chunk())
    })),
  }
}

fn entry_esm_runtime_chunk_merge<C: ExtrasContainer>() -> InterleavedEntry {
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(|| {
      let mut lhs: Vec<C> = (0..BATCH).map(|_| C::default()).collect();
      let mut rhs: Vec<C> = (0..BATCH)
        .map(|_| {
          let mut c = C::default();
          c.write_esm_runtime_chunk();
          c
        })
        .collect();
      let start = Instant::now();
      for (l, r) in lhs.iter_mut().zip(rhs.drain(..)) {
        l.merge_from(r);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      drop(black_box(lhs));
      drop(black_box(rhs));
      elapsed
    }),
    measure_alloc: None,
  }
}

fn entry_loader_8fields_write<C: ExtrasContainer>() -> InterleavedEntry {
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(|| {
      let mut items: Vec<C> = (0..BATCH).map(|_| C::default()).collect();
      let start = Instant::now();
      for (i, item) in items.iter_mut().enumerate() {
        item.write_loader_8fields(i);
      }
      let elapsed = start.elapsed().as_nanos() as f64;
      drop(black_box(items));
      elapsed
    }),
    measure_alloc: Some(Box::new(|| {
      measure_alloc_retained::<C, _>(|c, i| c.write_loader_8fields(i))
    })),
  }
}

fn entry_loader_8fields_lifecycle<C: ExtrasContainer>() -> InterleavedEntry {
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(|| {
      let start = Instant::now();
      let mut items = Vec::with_capacity(BATCH);
      for i in 0..BATCH {
        let mut c = C::default();
        c.write_loader_8fields(i);
        items.push(c);
      }
      drop(black_box(items));
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_loader_8fields_eq<C: ExtrasContainer>() -> InterleavedEntry {
  let (lhs, rhs): (Vec<C>, Vec<C>) = if alloc_tracker::IS_COUNTING {
    (Vec::new(), Vec::new())
  } else {
    let a = (0..BATCH)
      .map(|i| {
        let mut c = C::default();
        c.write_loader_8fields(i);
        c
      })
      .collect();
    let b = (0..BATCH)
      .map(|i| {
        let mut c = C::default();
        c.write_loader_8fields(i);
        c
      })
      .collect();
    (a, b)
  };
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut eq_count = 0usize;
      for (a, b) in lhs.iter().zip(rhs.iter()) {
        if a.eq_all_entries(b) {
          eq_count += 1;
        }
      }
      black_box(eq_count);
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn entry_loader_8fields_iter<C: ExtrasContainer>() -> InterleavedEntry {
  let items: Vec<C> = if alloc_tracker::IS_COUNTING {
    Vec::new()
  } else {
    (0..BATCH)
      .map(|i| {
        let mut c = C::default();
        c.write_loader_8fields(i);
        c
      })
      .collect()
  };
  InterleavedEntry {
    implementation: C::NAME,
    run_once: Box::new(move || {
      let start = Instant::now();
      let mut acc = 0usize;
      for item in &items {
        acc += item.walk_all_entries();
      }
      black_box(acc);
      start.elapsed().as_nanos() as f64
    }),
    measure_alloc: None,
  }
}

fn make_cache_entry(implementation: &'static str, mut f: impl FnMut() -> usize + 'static) -> InterleavedEntry {
  if alloc_tracker::IS_COUNTING {
    InterleavedEntry {
      implementation,
      run_once: Box::new(|| 0.0),
      measure_alloc: Some(Box::new(move || {
        black_box(f()); // warm
        alloc_tracker::reset();
        black_box(f());
        let snap = alloc_tracker::snapshot();
        let b = BATCH as f64;
        AllocStats {
          allocs_per_op: snap.allocs as f64 / b,
          reallocs_per_op: snap.reallocs as f64 / b,
          alloc_bytes_per_op: snap.alloc_bytes as f64 / b,
          retained_heap_bytes_per_op: snap.live_bytes as f64 / b,
          inline_bytes_per_op: 0,
          retained_total_bytes_per_op: snap.live_bytes as f64 / b,
        }
      })),
    }
  } else {
    InterleavedEntry {
      implementation,
      run_once: Box::new(move || {
        let start = Instant::now();
        black_box(f());
        start.elapsed().as_nanos() as f64
      }),
      measure_alloc: None,
    }
  }
}

fn run_cache_benchmarks(rows: &mut Vec<BenchRow>) {
  // (A) rslib 2-key extras map
  let rslib_serde: Vec<serde_json::Map<String, serde_json::Value>> = (0..BATCH)
    .map(|_| {
      let mut m = serde_json::Map::new();
      m.write_hashbang("/usr/bin/env node");
      m.write_directives(&["use client"]);
      m
    })
    .collect();
  let rslib_simd_owned: Vec<simd_json::owned::Object> = (0..BATCH)
    .map(|_| {
      let mut m = simd_json::owned::Object::new();
      m.write_hashbang("/usr/bin/env node");
      m.write_directives(&["use client"]);
      m
    })
    .collect();
  let rslib_simd_borrowed: Vec<simd_json::borrowed::Object<'static>> = (0..BATCH)
    .map(|_| {
      let mut m = simd_json::borrowed::Object::new();
      m.write_hashbang("/usr/bin/env node");
      m.write_directives(&["use client"]);
      m
    })
    .collect();
  let rslib_simd_owned_val: Vec<OwnedValue> = (0..BATCH)
    .map(|_| {
      let mut m = simd_json::owned::Object::new();
      m.write_hashbang("/usr/bin/env node");
      m.write_directives(&["use client"]);
      OwnedValue::Object(Box::new(m))
    })
    .collect();
  let rslib_simd_borrowed_val: Vec<BorrowedValue<'static>> = (0..BATCH)
    .map(|_| {
      let mut m = simd_json::borrowed::Object::new();
      m.write_hashbang("/usr/bin/env node");
      m.write_directives(&["use client"]);
      BorrowedValue::Object(Box::new(m))
    })
    .collect();
  let rslib_json_strings: Vec<String> = rslib_serde
    .iter()
    .map(|m| simd_json::to_string(m).unwrap())
    .collect();

  let rslib_json_strings_ser = rslib_json_strings.clone();
  let rslib_atom_strs: Vec<BuildInfoExtras<String>> = (0..BATCH)
    .map(|_| {
      let mut e = BuildInfoExtras::default();
      e.write_hashbang("/usr/bin/env node");
      e.write_directives(&["use client"]);
      e
    })
    .collect();
  let rslib_serde_clone = rslib_serde.clone();
  run_interleaved_scenario(
    rows,
    "cache_serialize_rslib",
    vec![
      make_cache_entry("serde_map + simd_json::to_string (current)", move || {
        rslib_serde.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("serde_map + serde_json::to_string", move || {
        rslib_serde_clone.iter().map(|m| serde_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_owned_obj + simd_json::to_string", move || {
        rslib_simd_owned.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_owned_val + Writable::encode", move || {
        rslib_simd_owned_val.iter().map(|v| v.encode().len()).sum()
      }),
      make_cache_entry("simd_borrowed_obj + simd_json::to_string", move || {
        rslib_simd_borrowed.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_borrowed_val + Writable::encode", move || {
        rslib_simd_borrowed_val.iter().map(|v| v.encode().len()).sum()
      }),
      make_cache_entry("atom_json_str (clone strings, zero-codec)", move || {
        rslib_atom_strs
          .iter()
          .map(|m| m.iter().map(|(k, v)| k.as_str().len() + v.clone().len()).sum::<usize>())
          .sum()
      }),
      make_cache_entry("whole_json_str (clone string, zero-codec)", move || {
        rslib_json_strings_ser.iter().map(|s| s.clone().len()).sum()
      }),
    ],
  );

  let j1 = rslib_json_strings.clone();
  let j2 = rslib_json_strings.clone();
  let j3 = rslib_json_strings.clone();
  let j4 = rslib_json_strings.clone();
  let j5 = rslib_json_strings.clone();
  let j6 = rslib_json_strings;
  run_interleaved_scenario(
    rows,
    "cache_deserialize_rslib",
    vec![
      make_cache_entry("serde_json::from_str -> serde_map (current)", move || {
        j1.iter()
          .map(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap().len())
          .sum()
      }),
      make_cache_entry("simd_json::to_owned_value (fresh buffers)", move || {
        j2.iter()
          .map(|s| {
            let mut bytes = s.as_bytes().to_vec();
            simd_json::to_owned_value(&mut bytes).unwrap().as_object().map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::to_owned_value_with_buffers (reused)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(256);
        j3.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::to_owned_value_with_buffers(&mut scratch, &mut bufs)
              .unwrap()
              .as_object()
              .map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::to_borrowed_value -> into_static (reused)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(256);
        j4.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::to_borrowed_value_with_buffers(&mut scratch, &mut bufs)
              .unwrap()
              .into_static()
              .as_object()
              .map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::serde::from_slice -> serde_map", move || {
        let mut scratch = Vec::with_capacity(256);
        j5.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::serde::from_slice::<serde_json::Map<String, serde_json::Value>>(&mut scratch)
              .unwrap()
              .len()
          })
          .sum()
      }),
      make_cache_entry("whole_json_str (clone string, zero-codec)", move || {
        j6.iter().map(|s| s.clone().len()).sum()
      }),
    ],
  );

  // (B) loader 8-field nested extras map
  let loader_serde: Vec<serde_json::Map<String, serde_json::Value>> = (0..BATCH)
    .map(|i| {
      let mut m = serde_json::Map::new();
      m.write_loader_8fields(i);
      m
    })
    .collect();
  let loader_simd_owned: Vec<simd_json::owned::Object> = (0..BATCH)
    .map(|i| {
      let mut m = simd_json::owned::Object::new();
      m.write_loader_8fields(i);
      m
    })
    .collect();
  let loader_simd_borrowed: Vec<simd_json::borrowed::Object<'static>> = (0..BATCH)
    .map(|i| {
      let mut m = simd_json::borrowed::Object::new();
      m.write_loader_8fields(i);
      m
    })
    .collect();
  let loader_simd_owned_val: Vec<OwnedValue> = (0..BATCH)
    .map(|i| {
      let mut m = simd_json::owned::Object::new();
      m.write_loader_8fields(i);
      OwnedValue::Object(Box::new(m))
    })
    .collect();
  let loader_simd_borrowed_val: Vec<BorrowedValue<'static>> = (0..BATCH)
    .map(|i| {
      let mut m = simd_json::borrowed::Object::new();
      m.write_loader_8fields(i);
      BorrowedValue::Object(Box::new(m))
    })
    .collect();
  let loader_json_strings: Vec<String> = loader_serde
    .iter()
    .map(|m| simd_json::to_string(m).unwrap())
    .collect();

  let loader_json_strings_ser = loader_json_strings.clone();
  let loader_atom_strs: Vec<BuildInfoExtras<String>> = (0..BATCH)
    .map(|i| {
      let mut e = BuildInfoExtras::default();
      e.write_loader_8fields(i);
      e
    })
    .collect();
  let loader_serde_clone = loader_serde.clone();
  run_interleaved_scenario(
    rows,
    "cache_serialize_loader8",
    vec![
      make_cache_entry("serde_map + simd_json::to_string (current)", move || {
        loader_serde.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("serde_map + serde_json::to_string", move || {
        loader_serde_clone.iter().map(|m| serde_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_owned_obj + simd_json::to_string", move || {
        loader_simd_owned.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_owned_val + Writable::encode", move || {
        loader_simd_owned_val.iter().map(|v| v.encode().len()).sum()
      }),
      make_cache_entry("simd_borrowed_obj + simd_json::to_string", move || {
        loader_simd_borrowed.iter().map(|m| simd_json::to_string(m).unwrap().len()).sum()
      }),
      make_cache_entry("simd_borrowed_val + Writable::encode", move || {
        loader_simd_borrowed_val.iter().map(|v| v.encode().len()).sum()
      }),
      make_cache_entry("atom_json_str (clone strings, zero-codec)", move || {
        loader_atom_strs
          .iter()
          .map(|m| m.iter().map(|(k, v)| k.as_str().len() + v.clone().len()).sum::<usize>())
          .sum()
      }),
      make_cache_entry("whole_json_str (clone string, zero-codec)", move || {
        loader_json_strings_ser.iter().map(|s| s.clone().len()).sum()
      }),
    ],
  );

  let l1 = loader_json_strings.clone();
  let l2 = loader_json_strings.clone();
  let l3 = loader_json_strings.clone();
  let l4 = loader_json_strings.clone();
  let l5 = loader_json_strings.clone();
  let l6 = loader_json_strings;
  run_interleaved_scenario(
    rows,
    "cache_deserialize_loader8",
    vec![
      make_cache_entry("serde_json::from_str -> serde_map (current)", move || {
        l1.iter()
          .map(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap().len())
          .sum()
      }),
      make_cache_entry("simd_json::to_owned_value (fresh buffers)", move || {
        l2.iter()
          .map(|s| {
            let mut bytes = s.as_bytes().to_vec();
            simd_json::to_owned_value(&mut bytes).unwrap().as_object().map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::to_owned_value_with_buffers (reused)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(512);
        l3.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::to_owned_value_with_buffers(&mut scratch, &mut bufs)
              .unwrap()
              .as_object()
              .map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::to_borrowed_value -> into_static (reused)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(512);
        l4.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::to_borrowed_value_with_buffers(&mut scratch, &mut bufs)
              .unwrap()
              .into_static()
              .as_object()
              .map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("simd_json::serde::from_slice -> serde_map", move || {
        let mut scratch = Vec::with_capacity(512);
        l5.iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::serde::from_slice::<serde_json::Map<String, serde_json::Value>>(&mut scratch)
              .unwrap()
              .len()
          })
          .sum()
      }),
      make_cache_entry("whole_json_str (clone string, zero-codec)", move || {
        l6.iter().map(|s| s.clone().len()).sum()
      }),
    ],
  );
}

/// Models Rust-side ingestion when JS calls JSON.stringify() and sends JSON string(s) across N-API.
fn run_preserialized_ingest_benchmark(rows: &mut Vec<BenchRow>) {
  let whole_inputs: Vec<String> = (0..BATCH)
    .map(|i| {
      let mut w = WholeJsonExtras::default();
      w.write_loader_8fields(i);
      w.0.unwrap()
    })
    .collect();
  let per_key_inputs: Vec<[(String, String); 8]> =
    (0..BATCH).map(build_loader_8fields_json_strs).collect();

  let w_serde = whole_inputs.clone();
  let w_simd = whole_inputs.clone();
  let w_atom_simd = whole_inputs.clone();
  let w_whole = whole_inputs;

  run_interleaved_scenario(
    rows,
    "loader_8fields_preserialized_ingest",
    vec![
      make_cache_entry("serde_map (parse JSON string via serde_json)", move || {
        w_serde
          .iter()
          .map(|s| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(s).unwrap().len())
          .sum()
      }),
      make_cache_entry("simd_owned_obj (parse via simd_json reused bufs)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(512);
        w_simd
          .iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            simd_json::to_owned_value_with_buffers(&mut scratch, &mut bufs)
              .unwrap()
              .as_object()
              .map_or(0, |o| o.len())
          })
          .sum()
      }),
      make_cache_entry("atom_simd_owned (parse via simd_json -> AtomMap)", move || {
        let mut bufs = Buffers::default();
        let mut scratch = Vec::with_capacity(512);
        w_atom_simd
          .iter()
          .map(|s| {
            scratch.clear();
            scratch.extend_from_slice(s.as_bytes());
            let dom = simd_json::to_owned_value_with_buffers(&mut scratch, &mut bufs).unwrap();
            let mut extras = BuildInfoExtras::default();
            if let OwnedValue::Object(obj) = dom {
              for (k, v) in *obj {
                extras.insert(k, v);
              }
            }
            extras.len()
          })
          .sum()
      }),
      make_cache_entry("atom_json_str (insert 8 pre-serialized strings)", move || {
        per_key_inputs
          .iter()
          .map(|entries| {
            let mut extras = BuildInfoExtras::default();
            for (k, v) in entries {
              extras.insert(k.as_str(), v.clone());
            }
            extras.len()
          })
          .sum()
      }),
      make_cache_entry("whole_json_str (store 1 JSON string directly)", move || {
        w_whole
          .iter()
          .map(|s| {
            let w = WholeJsonExtras(Some(s.clone()));
            w.0.as_ref().map_or(0, String::len)
          })
          .sum()
      }),
    ],
  );
}

fn main() {
  warmup_cpu_frequency();

  let type_sizes = vec![
    TypeSizeRow {
      type_name: "serde_json::Value",
      bytes: size_of::<serde_json::Value>(),
    },
    TypeSizeRow {
      type_name: "serde_json::Map<String, Value>",
      bytes: size_of::<serde_json::Map<String, serde_json::Value>>(),
    },
    TypeSizeRow {
      type_name: "simd_json::OwnedValue",
      bytes: size_of::<OwnedValue>(),
    },
    TypeSizeRow {
      type_name: "simd_json::owned::Object",
      bytes: size_of::<simd_json::owned::Object>(),
    },
    TypeSizeRow {
      type_name: "simd_json::BorrowedValue<'static>",
      bytes: size_of::<BorrowedValue<'static>>(),
    },
    TypeSizeRow {
      type_name: "simd_json::borrowed::Object<'static>",
      bytes: size_of::<simd_json::borrowed::Object<'static>>(),
    },
    TypeSizeRow {
      type_name: "BuildInfoExtras<serde_json::Value>",
      bytes: size_of::<BuildInfoExtras<serde_json::Value>>(),
    },
    TypeSizeRow {
      type_name: "BuildInfoExtras<simd_json::OwnedValue>",
      bytes: size_of::<BuildInfoExtras<OwnedValue>>(),
    },
    TypeSizeRow {
      type_name: "BuildInfoExtras<simd_json::BorrowedValue<'static>>",
      bytes: size_of::<BuildInfoExtras<BorrowedValue<'static>>>(),
    },
    TypeSizeRow {
      type_name: "BuildInfoExtras<String>",
      bytes: size_of::<BuildInfoExtras<String>>(),
    },
    TypeSizeRow {
      type_name: "WholeJsonExtras (Option<String>)",
      bytes: size_of::<WholeJsonExtras>(),
    },
    TypeSizeRow {
      type_name: "Atom",
      bytes: size_of::<Atom>(),
    },
  ];

  let mut benchmarks = Vec::new();
  run_interleaved_scenario(&mut benchmarks, "empty_default_lifecycle", for_all_containers!(entry_empty_default));
  run_interleaved_scenario(&mut benchmarks, "hashbang_write_only", for_all_containers!(entry_hashbang_write));
  run_interleaved_scenario(&mut benchmarks, "hashbang_lifecycle", for_all_containers!(entry_hashbang_lifecycle));
  run_interleaved_scenario(&mut benchmarks, "hashbang_read_only", for_all_containers!(entry_hashbang_read));
  run_interleaved_scenario(&mut benchmarks, "react_directives_1_write_only", for_all_containers!(entry_directives_1_write));
  run_interleaved_scenario(&mut benchmarks, "react_directives_1_lifecycle", for_all_containers!(entry_directives_1_lifecycle));
  run_interleaved_scenario(&mut benchmarks, "react_directives_2_write_only", for_all_containers!(entry_directives_2_write));
  run_interleaved_scenario(&mut benchmarks, "react_directives_1_read_only", for_all_containers!(entry_directives_1_read));
  run_interleaved_scenario(&mut benchmarks, "rslib_combined_lifecycle", for_all_containers!(entry_rslib_combined));
  run_interleaved_scenario(&mut benchmarks, "rslib_unchanged_overwrite", for_all_containers!(entry_rslib_unchanged_overwrite));
  run_interleaved_scenario(&mut benchmarks, "esm_runtime_chunk_lifecycle", for_all_containers!(entry_esm_runtime_chunk));
  run_interleaved_scenario(&mut benchmarks, "esm_runtime_chunk_merge", for_all_containers!(entry_esm_runtime_chunk_merge));
  run_interleaved_scenario(&mut benchmarks, "loader_8fields_write_only", for_all_containers!(entry_loader_8fields_write));
  run_interleaved_scenario(&mut benchmarks, "loader_8fields_lifecycle", for_all_containers!(entry_loader_8fields_lifecycle));
  run_interleaved_scenario(&mut benchmarks, "loader_8fields_eq_check", for_all_containers!(entry_loader_8fields_eq));
  run_interleaved_scenario(&mut benchmarks, "loader_8fields_iter_read", for_all_containers!(entry_loader_8fields_iter));

  let mut cache_benchmarks = Vec::new();
  run_cache_benchmarks(&mut cache_benchmarks);
  run_preserialized_ingest_benchmark(&mut cache_benchmarks);

  let report = FullReport {
    allocator: alloc_tracker::ALLOCATOR_NAME,
    serde_preserve_order: cfg!(feature = "preserve_order"),
    batch: BATCH,
    warmup_rounds: WARMUP_ROUNDS,
    measured_rounds: MEASURED_ROUNDS,
    interleaved_rotated: true,
    type_sizes,
    benchmarks,
    cache_benchmarks,
  };

  println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
