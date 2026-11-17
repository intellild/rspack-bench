import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createReadStream } from 'node:fs';
import { mkdir, readFile, writeFile, rm, readdir } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { scenarios } from './config.mjs';

assert(process.argv[2], 'Usage: node cases/rule-options-dom/matrix.mjs <prepared-run-directory>');
const root = path.resolve(process.argv[2]);
const results = path.join(root, 'results');
const versions = ['main', 'current'];
const rounds = 5;
const json = (file, data) => writeFile(file, JSON.stringify(data, null, 2) + '\n');
async function hash(file) {
  const h = createHash('sha256');
  for await (const b of createReadStream(file)) h.update(b);
  return h.digest('hex');
}
async function hashes(dir, base = dir) {
  const entries = {};
  for (const item of await readdir(dir, { withFileTypes: true })) {
    if (item.name === 'node_modules') continue;
    const file = path.join(dir, item.name);
    if (item.isDirectory()) Object.assign(entries, await hashes(file, base));
    else if (item.isFile()) entries[path.relative(base, file)] = await hash(file);
  }
  return entries;
}
await mkdir(results);
for (const name of ['raw', 'jobs', 'logs']) await mkdir(path.join(results, name));
const buildHashes = {};
for (const version of versions) buildHashes[version] = await hashes(path.join(root, 'builds', version));
const metadata = {
  startedAt: new Date().toISOString(), versions: Object.fromEntries(await Promise.all(versions.map(async v => [v, (await readFile(path.join(root, 'builds', v, 'revision'), 'utf8')).trim()]))),
  buildHashes, node: process.version, cpu: os.cpus()[0].model, logicalCpus: os.cpus().length,
  threads: 8, profile: 'release; default Cargo release profile; fat LTO; codegen-units=1; build-std; x86_64-unknown-linux-gnu; plugin,info-level',
  modules: 100000, sourceBytes: 32, rounds, scenarios,
  timing: 'compiler construction through compiler.run callback; fresh process per sample; no persistent compiler/cache',
  rss: 'process.resourceUsage().maxRSS at run callback, includes process startup; bytes converted to MiB',
  order: 'one excluded audit per version/scenario; measured scenario order rotates each round; version order alternates',
  benchmarkSource: 'rspack-bench fixture/config/worker reused from previous rule-options graph benchmark',
  loadAtStart: os.loadavg(), totalMemory: os.totalmem(), freeMemory: os.freemem(),
};
await json(path.join(results, 'metadata.json'), metadata);
const env = { ...process.env, RAYON_NUM_THREADS: '8', RSPACK_NUM_THREADS: '8', RSPACK_LOADER_WORKER_THREADS: '8', UV_THREADPOOL_SIZE: '8' };
const rows = [];
const bundleHashes = {};
async function run(version, scenario, round, audit) {
  const id = `${scenario}-${version}-${round}`;
  const native = path.join(root, 'builds', version, 'rspack.node');
  const job = { version, scenario, round, audit, fixture: path.join(root, 'fixture'), modules: 100000,
    sourceBytes: 32, metadataBytes: 0, sampleMs: 5, core: path.join(root, 'builds', version, 'core/dist/index.js'), native,
    output: path.join(root, 'output', id), result: path.join(results, 'raw', id + '.json') };
  const jobPath = path.join(results, 'jobs', id + '.json');
  await json(jobPath, job);
  const child = spawnSync(process.execPath, ['--expose-gc', path.join(import.meta.dirname, 'run-build.mjs'), jobPath], {
    env: { ...env, NAPI_RS_NATIVE_LIBRARY_PATH: native }, encoding: 'utf8', timeout: 600000, maxBuffer: 16 * 1024 * 1024,
  });
  await writeFile(path.join(results, 'logs', id + '.log'), (child.stdout ?? '') + (child.stderr ?? ''));
  process.stdout.write(child.stdout ?? '');
  assert.equal(child.status, 0, `${id}: ${child.error ?? child.signal ?? child.stderr}`);
  const data = JSON.parse(await readFile(job.result, 'utf8'));
  const key = `${scenario}/${version}`;
  if (audit) bundleHashes[key] = data.validation.outputSha256;
  else {
    assert.equal(data.validation.outputSha256, bundleHashes[key], `${id} differs from audit`);
    rows.push(data);
  }
  await rm(job.output, { recursive: true });
}
for (const scenario of scenarios) for (const version of versions) await run(version, scenario, 'audit', true);
for (let round = 1; round <= rounds; round++) {
  const selected = scenarios.slice((round - 1) % 4).concat(scenarios.slice(0, (round - 1) % 4));
  const order = round % 2 ? versions : [...versions].reverse();
  for (const scenario of selected) for (const version of order) await run(version, scenario, round, false);
}
const distribution = values => {
  const ordered = values.toSorted((a,b) => a-b);
  return { median: ordered[Math.floor(ordered.length/2)], min: ordered[0], max: ordered.at(-1), samples: values };
};
const summary = scenarios.map(scenario => {
  const result = { scenario, versions: {} };
  for (const version of versions) {
    const samples = rows.filter(row => row.version === version && row.scenario === scenario);
    assert.equal(samples.length, rounds);
    result.versions[version] = {
      seconds: distribution(samples.map(row => row.elapsedMs/1000)),
      rssMiB: distribution(samples.map(row => row.metrics.peakRssBytes/2**20)),
    };
  }
  result.deltaPercent = Object.fromEntries(['seconds','rssMiB'].map(metric => [metric, (result.versions.current[metric].median/result.versions.main[metric].median-1)*100]));
  result.paired = Object.fromEntries(['seconds','rssMiB'].map(metric => [metric, distribution(result.versions.current[metric].samples.map((v,i) => v-result.versions.main[metric].samples[i]))]));
  return result;
});
for (const version of versions) assert.deepEqual(await hashes(path.join(root, 'builds', version)), buildHashes[version], 'Build changed');
metadata.finishedAt = new Date().toISOString();
metadata.loadAtEnd = os.loadavg();
metadata.bundleHashes = bundleHashes;
metadata.crossVersionBundlesEqual = scenarios.every(s => bundleHashes[`${s}/main`] === bundleHashes[`${s}/current`]);
await json(path.join(results, 'metadata.json'), metadata);
await json(path.join(results, 'summary.json'), summary);
console.table(summary.map(r => ({ scenario:r.scenario, mainSeconds:r.versions.main.seconds.median, currentSeconds:r.versions.current.seconds.median, timeDelta:r.deltaPercent.seconds, mainRssMiB:r.versions.main.rssMiB.median, currentRssMiB:r.versions.current.rssMiB.median, rssDelta:r.deltaPercent.rssMiB })));
