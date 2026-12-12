import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { createReadStream } from 'node:fs';
import { mkdir, readFile, writeFile, rm, readdir, stat } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import os from 'node:os';
import path from 'node:path';
import { scenarios as allScenarios } from './config.mjs';

function parseArgs(argv) {
  const args = {
    rounds: 5,
    threads: 8,
    sampleMs: 5,
    versions: ['extras', 'simple', 'proxy'],
    allowStaleVersions: [],
    scenarios: allScenarios,
    heapSnapshotScenarios: ['early-cache-sync'],
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (!arg.startsWith('--') && !args.root) args.root = arg;
    else if (arg === '--rounds') args.rounds = Number(argv[++i]);
    else if (arg === '--threads') args.threads = Number(argv[++i]);
    else if (arg === '--sample-ms') args.sampleMs = Number(argv[++i]);
    else if (arg === '--versions') args.versions = argv[++i].split(',');
    else if (arg === '--allow-stale-versions')
      args.allowStaleVersions = argv[++i].split(',').filter(Boolean);
    else if (arg === '--scenarios') args.scenarios = argv[++i].split(',');
    else if (arg === '--heap-snapshot-scenarios')
      args.heapSnapshotScenarios = argv[++i].split(',').filter(Boolean);
    else if (arg === '--no-heap-snapshots') args.heapSnapshotScenarios = [];
    else if (arg === '--results-dir') args.resultsDir = argv[++i];
    else throw new Error(`Unknown argument: ${arg}`);
  }
  return args;
}

const args = parseArgs(process.argv.slice(2));
assert(
  args.root,
  'Usage: node cases/build-info-sync/matrix.mjs <prepared-run-dir> [--rounds 5] [--threads 8] [--scenarios ...]',
);

const root = path.resolve(args.root);
const fixtureManifest = JSON.parse(
  await readFile(path.join(root, 'fixture.json'), 'utf8'),
);
const results = args.resultsDir
  ? path.resolve(args.resultsDir)
  : path.join(root, 'results');
const versions = args.versions;
const scenarios = args.scenarios;
const rounds = args.rounds;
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

await mkdir(results, { recursive: true });
for (const name of ['raw', 'jobs', 'logs', 'heaps']) {
  await mkdir(path.join(results, name), { recursive: true });
}

const buildHashes = {};
const versionInfo = {};
for (const version of versions) {
  const dir = path.join(root, 'builds', version);
  buildHashes[version] = await hashes(dir);
  const revision = (await readFile(path.join(dir, 'revision'), 'utf8')).trim();
  const branch = (await readFile(path.join(dir, 'branch'), 'utf8')).trim();
  const nativeStat = await stat(path.join(dir, 'rspack.node'));
  versionInfo[version] = {
    branch,
    revision,
    nativeBytes: nativeStat.size,
  };
}

const metadata = {
  startedAt: new Date().toISOString(),
  versions: versionInfo,
  buildHashes,
  node: process.version,
  cpu: os.cpus()[0].model,
  logicalCpus: os.cpus().length,
  threads: args.threads,
  profile:
    'release; default Cargo release profile; fat LTO; codegen-units=1; build-std; x86_64-unknown-linux-gnu; plugin,info-level',
  modules: fixtureManifest.count,
  sourceBytes: fixtureManifest.sourceBytes,
  fixtureSha256: fixtureManifest.sha256,
  rounds,
  scenarios,
  allowStaleVersions: args.allowStaleVersions,
  timing:
    'compiler construction through compiler.run callback; fresh process per sample; serial execution',
  rss: 'process.resourceUsage().maxRSS at run callback (includes process startup); bytes converted to MiB',
  retainedHeap:
    'process.memoryUsage().heapUsed after 3 forced GC/setImmediate passes with Compiler & Stats still live',
  order:
    'one excluded audit per version/scenario; measured scenario order rotates each round; version order rotates each round',
  loadAtStart: os.loadavg(),
  totalMemory: os.totalmem(),
  freeMemory: os.freemem(),
};
await json(path.join(results, 'metadata.json'), metadata);

const env = {
  ...process.env,
  RAYON_NUM_THREADS: String(args.threads),
  RSPACK_NUM_THREADS: String(args.threads),
  RSPACK_LOADER_WORKER_THREADS: String(args.threads),
  UV_THREADPOOL_SIZE: String(args.threads),
};

const rows = [];
const bundleHashes = {};
const auditTrackers = {};
const allowStaleVersions = new Set(args.allowStaleVersions);

async function run(version, scenario, round, audit, heapSnapshot = null) {
  const id = `${scenario}-${version}-${round}`;
  const native = path.join(root, 'builds', version, 'rspack.node');
  const job = {
    version,
    scenario,
    round,
    audit,
    allowStaleSync: allowStaleVersions.has(version),
    heapSnapshot,
    fixture: path.join(root, 'fixture'),
    modules: fixtureManifest.count,
    sourceBytes: fixtureManifest.sourceBytes,
    sampleMs: args.sampleMs,
    core: path.join(root, 'builds', version, 'core/dist/index.js'),
    native,
    output: path.join(root, 'output', id),
    result: path.join(results, 'raw', `${id}.json`),
  };
  const jobPath = path.join(results, 'jobs', `${id}.json`);
  await json(jobPath, job);
  const child = spawnSync(
    process.execPath,
    ['--expose-gc', path.join(import.meta.dirname, 'run-build.mjs'), jobPath],
    {
      env: { ...env, NAPI_RS_NATIVE_LIBRARY_PATH: native },
      encoding: 'utf8',
      timeout: 600000,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  await writeFile(
    path.join(results, 'logs', `${id}.log`),
    (child.stdout ?? '') + (child.stderr ?? ''),
  );
  process.stdout.write(child.stdout ?? '');
  if (child.stderr) process.stderr.write(child.stderr);
  assert.equal(
    child.status,
    0,
    `${id} failed: ${child.error ?? child.signal ?? child.stderr}`,
  );
  const data = JSON.parse(await readFile(job.result, 'utf8'));
  const key = `${scenario}/${version}`;
  if (audit) {
    bundleHashes[key] = data.validation.outputSha256;
    auditTrackers[key] = data.tracker;
  } else if (!heapSnapshot) {
    assert.equal(
      data.validation.outputSha256,
      bundleHashes[key],
      `${id} output differs from audit`,
    );
    rows.push(data);
  }
  await rm(job.output, { recursive: true, force: true });
}

// 1. Audit pass (excluded from measured statistics)
for (const scenario of scenarios) {
  for (const version of versions) {
    await run(version, scenario, 'audit', true);
  }
}

// 2. Measured rounds with rotating scenario and version order
for (let round = 1; round <= rounds; round++) {
  const sOffset = (round - 1) % scenarios.length;
  const rotatedScenarios = scenarios
    .slice(sOffset)
    .concat(scenarios.slice(0, sOffset));
  const vOffset = (round - 1) % versions.length;
  const rotatedVersions = versions
    .slice(vOffset)
    .concat(versions.slice(0, vOffset));
  for (const scenario of rotatedScenarios) {
    for (const version of rotatedVersions) {
      await run(version, scenario, round, false);
    }
  }
}

// 3. Diagnostic V8 heap snapshots (separate excluded pass)
for (const heapScenario of args.heapSnapshotScenarios) {
  if (!scenarios.includes(heapScenario)) continue;
  for (const version of versions) {
    const snapPath = path.join(
      results,
      'heaps',
      `${heapScenario}-${version}.heapsnapshot`,
    );
    await run(version, heapScenario, 'heap', false, snapPath);
  }
}

const distribution = (values) => {
  const ordered = values.toSorted((a, b) => a - b);
  return {
    median: ordered[Math.floor(ordered.length / 2)],
    min: ordered[0],
    max: ordered.at(-1),
    samples: values,
  };
};

const MiB = 2 ** 20;
const summary = scenarios.map((scenario) => {
  const result = { scenario, versions: {} };
  for (const version of versions) {
    const samples = rows.filter(
      (row) => row.version === version && row.scenario === scenario,
    );
    assert.equal(samples.length, rounds);
    result.versions[version] = {
      buildMs: distribution(samples.map((r) => r.elapsedMs)),
      peakRssMiB: distribution(samples.map((r) => r.metrics.peakRssBytes / MiB)),
      sampledPeakHeapMiB: distribution(
        samples.map((r) => r.metrics.sampledPeakHeapBytes / MiB),
      ),
      retainedHeapMiB: distribution(
        samples.map((r) => r.metrics.retainedBuildHeapBytes / MiB),
      ),
      retainedHeapAboveBaselineMiB: distribution(
        samples.map((r) => r.metrics.retainedBuildHeapAboveBaselineBytes / MiB),
      ),
    };
  }
  const base = versions[0];
  result.deltaVsFirstPercent = {};
  for (const version of versions.slice(1)) {
    result.deltaVsFirstPercent[version] = Object.fromEntries(
      [
        'buildMs',
        'peakRssMiB',
        'sampledPeakHeapMiB',
        'retainedHeapMiB',
        'retainedHeapAboveBaselineMiB',
      ].map((metric) => [
        metric,
        (result.versions[version][metric].median /
          result.versions[base][metric].median -
          1) *
          100,
      ]),
    );
  }
  return result;
});

for (const version of versions) {
  assert.deepEqual(
    await hashes(path.join(root, 'builds', version)),
    buildHashes[version],
    `Build snapshot changed during run: ${version}`,
  );
}

metadata.finishedAt = new Date().toISOString();
metadata.loadAtEnd = os.loadavg();
metadata.bundleHashes = bundleHashes;
metadata.auditTrackers = auditTrackers;
metadata.crossVersionBundlesEqual = scenarios.every((s) =>
  versions.every((v) => bundleHashes[`${s}/${v}`] === bundleHashes[`${s}/${versions[0]}`]),
);

await json(path.join(results, 'metadata.json'), metadata);
await json(path.join(results, 'summary.json'), summary);

console.table(
  summary.map((r) => {
    const row = { scenario: r.scenario };
    for (const v of versions) {
      row[`${v}_ms`] = Number(r.versions[v].buildMs.median.toFixed(1));
      row[`${v}_rssMiB`] = Number(r.versions[v].peakRssMiB.median.toFixed(1));
      row[`${v}_retHeapMiB`] = Number(
        r.versions[v].retainedHeapAboveBaselineMiB.median.toFixed(2),
      );
    }
    return row;
  }),
);
