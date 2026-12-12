import assert from 'node:assert/strict';
import { cp, mkdir, realpath, symlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { generate } from './fixture.mjs';

function parseArgs(argv) {
  const args = { modules: 10000, sourceBytes: 64, versions: [] };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--output') args.output = argv[++i];
    else if (arg === '--modules') args.modules = Number(argv[++i]);
    else if (arg === '--source-bytes') args.sourceBytes = Number(argv[++i]);
    else if (arg === '--snapshot') {
      // --snapshot <name> <repoPath> <nativePath>
      const name = argv[++i];
      const repoPath = argv[++i];
      const nativePath = argv[++i];
      args.versions.push({ name, repoPath, nativePath });
    } else if (arg === '--generate-fixture-only') {
      args.generateFixtureOnly = true;
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }
  return args;
}

const args = parseArgs(process.argv.slice(2));
assert(
  args.output && (args.versions.length > 0 || args.generateFixtureOnly),
  'Usage: node cases/build-info-sync/prepare.mjs --output <dir> [--modules 10000] [--source-bytes 64] --snapshot <name> <repo> <release.node> [...]',
);

const root = path.resolve(args.output);
await mkdir(root, { recursive: true });

for (const { name, repoPath, nativePath } of args.versions) {
  const repo = await realpath(repoPath);
  const core = path.join(repo, 'packages/rspack');
  const dest = path.join(root, 'builds', name);
  await mkdir(path.join(dest, 'core'), { recursive: true });
  for (const item of ['dist', 'compiled', 'package.json']) {
    await cp(path.join(core, item), path.join(dest, 'core', item), {
      recursive: true,
    });
  }
  await symlink(
    path.join(core, 'node_modules'),
    path.join(dest, 'core/node_modules'),
  );
  await cp(await realpath(nativePath), path.join(dest, 'rspack.node'));
  const revision = execFileSync('git', ['rev-parse', 'HEAD'], {
    cwd: repo,
    encoding: 'utf8',
  }).trim();
  let branch = execFileSync('git', ['rev-parse', '--abbrev-ref', 'HEAD'], {
    cwd: repo,
    encoding: 'utf8',
  }).trim();
  if (branch === 'HEAD') {
    branch = name;
  }
  await writeFile(path.join(dest, 'revision'), `${revision}\n`);
  await writeFile(path.join(dest, 'branch'), `${branch}\n`);
  console.log(`Snapshotted ${name} (${branch} @ ${revision.slice(0, 10)}) -> ${dest}`);
}

const fixtureDir = path.join(root, 'fixture');
const fixtureManifestPath = path.join(root, 'fixture.json');
if (args.generateFixtureOnly || args.versions.length > 0) {
  let exists = false;
  try {
    await realpath(fixtureManifestPath);
    exists = true;
  } catch {}
  if (!exists) {
    const manifest = await generate(fixtureDir, args.modules, args.sourceBytes);
    await writeFile(fixtureManifestPath, JSON.stringify(manifest, null, 2) + '\n');
    console.log(`Generated ${args.modules}-module fixture at ${fixtureDir}`);
  }
}
