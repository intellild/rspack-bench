import assert from 'node:assert/strict';
import { readFile, writeFile, realpath } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { createRequire } from 'node:module';
import path from 'node:path';
import { writeHeapSnapshot } from 'node:v8';
import { createConfig, ruleGroupCount } from './config.mjs';

const job = JSON.parse(await readFile(process.argv[2], 'utf8'));
const require = createRequire(import.meta.url);
const { rspack } = require(job.core);
assert.equal(typeof global.gc, 'function', 'Run with --expose-gc');
assert.deepEqual(Object.keys(require.cache).filter(file => file.endsWith('.node')), [await realpath(job.native)], 'Loaded native must match the pinned core/binding pair');

const config = createConfig(job);
let ruleOptionReads = null;
if (job.audit) {
  ruleOptionReads = 0;
  Object.defineProperty(config.module.rules[0].parser, 'dynamicImportMode', {
    enumerable: true,
    get() {
      ruleOptionReads++;
      return 'lazy';
    },
  });
}
const collect = async () => {
  for (let i = 0; i < 3; i++) {
    global.gc();
    await new Promise(resolve => setImmediate(resolve));
  }
};
await collect();
const baseline = process.memoryUsage();
const baselineHighWaterRss = process.resourceUsage().maxRSS * 1024;
const peaks = { rss: baseline.rss, heapUsed: baseline.heapUsed, external: baseline.external, arrayBuffers: baseline.arrayBuffers };
let sampleCount = 0;
function sample() {
  const memory = process.memoryUsage();
  for (const field of Object.keys(peaks)) peaks[field] = Math.max(peaks[field], memory[field]);
  sampleCount++;
  return memory;
}
const interval = setInterval(sample, job.sampleMs);
const start = performance.now();
let compiler = rspack(config);
let ruleOptionReadsBeforeModules = null;
if (job.audit) {
  compiler.hooks.thisCompilation.tap('RuleOptionReadAudit', () => {
    ruleOptionReadsBeforeModules = ruleOptionReads;
  });
}
let stats;
let atCallback;
let peakRss;
let elapsedMs;
try {
  stats = await new Promise((resolve, reject) => compiler.run((error, stats) => {
    elapsedMs = performance.now() - start;
    atCallback = sample();
    peakRss = process.resourceUsage().maxRSS * 1024;
    if (error) reject(error);
    else resolve(stats);
  }));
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
assert.equal(stats.hasErrors(), false, 'Compilation errors');
assert.equal(stats.hasWarnings(), false, 'Compilation warnings');
const bundle = await readFile(path.join(job.output, 'main.cjs'));
const outputSha256 = createHash('sha256').update(bundle).digest('hex');
let modules = null;
let ruleCombinations = null;
let modulesPerCombination = null;
let exportedSum = null;
if (job.audit) {
  const resources = new Set();
  const groups = new Map();
  const [commonRule, ...dimensions] = config.module.rules;
  for (const module of stats.compilation.modules) {
    const resource = module.resource;
    assert.equal(path.dirname(resource), job.fixture);
    assert.equal(module.type, 'javascript/auto');
    assert(commonRule.test.test(resource), 'The common parser rule must match');
    assert(!resources.has(resource), 'Every module has a unique resource');
    resources.add(resource);
    const key = dimensions.map(({ oneOf }) => {
      const matches = oneOf.flatMap(({ test }, i) => test.test(resource) ? [i] : []);
      assert.equal(matches.length, 1, 'Each dimension selects exactly one rule');
      return matches[0];
    }).join(',');
    groups.set(key, (groups.get(key) ?? 0) + 1);
  }
  modules = resources.size;
  assert.equal(modules, job.modules, 'Every generated module must be built');
  for (let i = 0; i < job.modules; i++) {
    const resource = path.join(job.fixture, `module-${String(i).padStart(5, '0')}.js`);
    assert(resources.has(resource), resource);
  }
  ruleCombinations = groups.size;
  assert.equal(ruleCombinations, Math.min(job.modules, ruleGroupCount(job.scenario)));
  let min = Infinity;
  let max = 0;
  for (const count of groups.values()) {
    min = Math.min(min, count);
    max = Math.max(max, count);
  }
  assert.equal(min, Math.floor(job.modules / ruleCombinations));
  assert.equal(max, Math.ceil(job.modules / ruleCombinations));
  modulesPerCombination = { min, max };
  assert.equal(ruleOptionReadsBeforeModules, 1, 'The shared parser option is read at initialization');
  assert.equal(ruleOptionReads, 1, 'The shared parser option is read only once');
  const exports = require(path.join(job.output, 'main.cjs'));
  exportedSum = exports.value;
  assert.equal(exportedSum, job.modules * (job.modules - 1) / 2);
  assert.equal(exports.padding.length, job.sourceBytes);
}
await new Promise((resolve, reject) => compiler.close(error => error ? reject(error) : resolve()));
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
const result = { heapSnapshot: job.heapSnapshot ?? null, version: job.version, scenario: job.scenario, round: job.round, audit: job.audit,
  elapsedMs, metrics, baseline, baselineHighWaterRss, atCallback, afterBuildGc, afterCloseGc,
  sampleMs: job.sampleMs, sampleCount,
  validation: { modules, ruleCombinations, modulesPerCombination, ruleOptionReadsBeforeModules, ruleOptionReads, outputSha256, exportedSum },
};
await writeFile(job.result, JSON.stringify(result, null, 2) + '\n');
console.log(`${job.scenario}/${job.version}/${job.round}: build ${elapsedMs.toFixed(1)} ms; RSS ${(peakRss / 2 ** 20).toFixed(2)} MiB; sampled heap ${(peaks.heapUsed / 2 ** 20).toFixed(2)} MiB`);
