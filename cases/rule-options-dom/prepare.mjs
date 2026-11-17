import assert from 'node:assert/strict';
import { cp, mkdir, realpath, symlink, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { execFileSync } from 'node:child_process';
import { generate } from './fixture.mjs';

const [output, mainRepo, mainNative, currentRepo, currentNative] = process.argv.slice(2);
assert(output && mainRepo && mainNative && currentRepo && currentNative,
  'Usage: node cases/rule-options-dom/prepare.mjs <new-run-dir> <main-repo> <main-release.node> <current-repo> <current-release.node>');
const root = path.resolve(output);
await mkdir(path.dirname(root), { recursive: true });
await mkdir(root); // Refuse to overwrite an existing run.
for (const [version, repoPath, nativePath] of [
  ['main', mainRepo, mainNative], ['current', currentRepo, currentNative],
]) {
  const repo = await realpath(repoPath);
  const core = path.join(repo, 'packages/rspack');
  const dest = path.join(root, 'builds', version);
  await mkdir(path.join(dest, 'core'), { recursive: true });
  for (const name of ['dist', 'compiled', 'package.json'])
    await cp(path.join(core, name), path.join(dest, 'core', name), { recursive: true });
  await symlink(path.join(core, 'node_modules'), path.join(dest, 'core/node_modules'));
  await cp(await realpath(nativePath), path.join(dest, 'rspack.node'));
  await writeFile(path.join(dest, 'revision'), execFileSync('git', ['rev-parse', 'HEAD'], { cwd: repo }));
}
const manifest = await generate(path.join(root, 'fixture'), 100000, 32);
await writeFile(path.join(root, 'fixture.json'), JSON.stringify(manifest, null, 2) + '\n');
console.log(`Prepared ${root}; run node cases/rule-options-dom/matrix.mjs ${root}`);
