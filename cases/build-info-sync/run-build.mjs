import assert from 'node:assert/strict';
import { readFile, writeFile, realpath } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import path from 'node:path';
import { writeHeapSnapshot } from 'node:v8';
import { createConfig } from './config.mjs';

const job = JSON.parse(await readFile(process.argv[2], 'utf8'));
const require = createRequire(import.meta.url);
const rspackPkg = require(job.core);
const { rspack } = rspackPkg;
assert.equal(typeof global.gc, 'function', 'Run with --expose-gc');
assert.deepEqual(
  Object.keys(require.cache).filter((file) => file.endsWith('.node')),
  [await realpath(job.native)],
  'Loaded native must match the pinned core/binding pair',
);

const tracker = {};
const config = createConfig(job, rspackPkg, tracker);
const collect = async () => {
  for (let i = 0; i < 3; i++) {
    global.gc();
    await new Promise((resolve) => setImmediate(resolve));
  }
};
await collect();
const baseline = process.memoryUsage();
const baselineHighWaterRss = process.resourceUsage().maxRSS * 1024;
const peaks = {
  rss: baseline.rss,
  heapUsed: baseline.heapUsed,
  external: baseline.external,
  arrayBuffers: baseline.arrayBuffers,
};
let sampleCount = 0;
function sample() {
  const memory = process.memoryUsage();
  for (const field of Object.keys(peaks)) {
    peaks[field] = Math.max(peaks[field], memory[field]);
  }
  sampleCount++;
  return memory;
}
const interval = setInterval(sample, job.sampleMs);
const start = performance.now();
let compiler = rspack(config);
let stats;
let atCallback;
let peakRss;
let elapsedMs;
try {
  stats = await new Promise((resolve, reject) =>
    compiler.run((error, runStats) => {
      elapsedMs = performance.now() - start;
      atCallback = sample();
      peakRss = process.resourceUsage().maxRSS * 1024;
      if (error) reject(error);
      else resolve(runStats);
    }),
  );
} finally {
  clearInterval(interval);
}
// Compiler and Stats deliberately remain reachable for this retained-heap snapshot.
await collect();
const afterBuildGc = process.memoryUsage();
if (job.heapSnapshot) {
  // Capture before stats conversion, validation, bundle reads, or compiler close.
  writeHeapSnapshot(job.heapSnapshot);
  console.log(`Heap snapshot: ${job.heapSnapshot}`);
}
assert.equal(stats.hasErrors(), false, `Compilation errors: ${stats.toString('errors-only')}`);
assert.equal(stats.hasWarnings(), false, `Compilation warnings: ${stats.toString('errors-warnings')}`);
const bundle = await readFile(path.join(job.output, 'main.cjs'));
const outputSha256 = createHash('sha256').update(bundle).digest('hex');

// Validate scenario invariants on every run (cheap integer checks on tracker).
if (job.scenario === 'control') {
  assert.equal(tracker.builtCount, job.modules);
  assert.equal(tracker.succeededCount, job.modules);
  assert.equal(tracker.finishMakeCount, job.modules);
} else if (job.scenario === 'early-cache-sync') {
  assert.equal(tracker.builtCount, job.modules);
  if (!job.allowStaleSync) {
    assert.equal(tracker.syncedInSucceed, job.modules);
    assert.equal(tracker.syncedInFinishMake, job.modules);
    if (job.audit) {
      // `extras` and `proxy` preserve unchanged JS object identity across syncs;
      // `simple` also preserves JS-only properties that were never synced from Rust.
      assert.equal(tracker.preservedIdentityCount, job.modules);
    }
  }
} else if (job.scenario === 'heavy-reads') {
  assert.equal(tracker.builtCount, job.modules);
  if (job.allowStaleSync) {
    assert(tracker.totalReads >= job.modules * 6 * 5);
    assert(tracker.totalKeysCount >= job.modules * 6);
  } else {
    assert.equal(tracker.totalReads, job.modules * 8 * 5);
    assert.equal(tracker.totalKeysCount, job.modules * 8);
  }
} else if (job.scenario === 'hook-churn-unread') {
  assert.equal(tracker.builtCount, job.modules);
  assert.equal(tracker.succeededCount, job.modules);
  assert.equal(tracker.finishModulesCount, job.modules);
  assert.equal(tracker.finishMakeCount, job.modules);
} else if (
  job.scenario === 'loader-commit-readonly' ||
  job.scenario === 'loader-commit-partial'
) {
  if (!job.allowStaleSync) {
    assert.equal(tracker.checkedCount, job.modules);
  }
}

let modules = null;
let exportedSum = null;
if (job.audit) {
  const fixtureReal = await realpath(job.fixture);
  const resources = new Set();
  for (const module of stats.compilation.modules) {
    const resource = module.resource;
    if (resource && path.dirname(resource) === fixtureReal) {
      resources.add(resource);
    }
  }
  modules = resources.size;
  assert.equal(modules, job.modules, 'Every generated module must be built');
  const exports = require(path.join(job.output, 'main.cjs'));
  exportedSum = exports.value;
  assert.equal(exportedSum, (job.modules * (job.modules - 1)) / 2);
  assert.equal(exports.padding.length, job.sourceBytes);
}
await new Promise((resolve, reject) =>
  compiler.close((error) => (error ? reject(error) : resolve())),
);
compiler = null;
stats = null;
if (job.audit) await collect();
const afterCloseGc = job.audit ? process.memoryUsage() : null;
const metrics = {
  buildMs: elapsedMs,
  peakRssBytes: peakRss,
  sampledPeakRssBytes: peaks.rss,
  sampledPeakHeapBytes: peaks.heapUsed,
  sampledPeakExternalBytes: peaks.external,
  sampledPeakArrayBufferBytes: peaks.arrayBuffers,
  callbackRssBytes: atCallback.rss,
  callbackHeapBytes: atCallback.heapUsed,
  retainedBuildHeapBytes: afterBuildGc.heapUsed,
  retainedBuildHeapAboveBaselineBytes: afterBuildGc.heapUsed - baseline.heapUsed,
};
const result = {
  heapSnapshot: job.heapSnapshot ?? null,
  version: job.version,
  scenario: job.scenario,
  round: job.round,
  audit: job.audit,
  elapsedMs,
  metrics,
  tracker,
  baseline,
  baselineHighWaterRss,
  atCallback,
  afterBuildGc,
  afterCloseGc,
  sampleMs: job.sampleMs,
  sampleCount,
  validation: { modules, outputSha256, exportedSum },
};
await writeFile(job.result, JSON.stringify(result, null, 2) + '\n');
console.log(
  `${job.scenario}/${job.version}/${job.round}: build ${elapsedMs.toFixed(1)} ms; RSS ${(peakRss / 2 ** 20).toFixed(2)} MiB; sampled heap ${(peaks.heapUsed / 2 ** 20).toFixed(2)} MiB; retained heap ${(afterBuildGc.heapUsed / 2 ** 20).toFixed(2)} MiB`,
);
