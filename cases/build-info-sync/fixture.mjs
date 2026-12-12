import { mkdir, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import path from 'node:path';

export async function generate(fixture, count, sourceBytes) {
  await mkdir(fixture, { recursive: true });
  const files = {};
  for (let base = 0; base < count; base += 128) {
    await Promise.all(
      Array.from({ length: Math.min(128, count - base) }, async (_, offset) => {
        const i = base + offset;
        const children = [2 * i + 1, 2 * i + 2].filter((id) => id < count);
        const name = `module-${String(i).padStart(5, '0')}.js`;
        const imports = children
          .map(
            (id, j) =>
              `import { value as child${j} } from './module-${String(id).padStart(5, '0')}.js';`,
          )
          .join('\n');
        const content = [
          '#!/usr/bin/env node',
          "'use client';",
          imports,
          `export const value = ${i}${children.map((_, j) => ` + child${j}`).join('')};`,
          `export const padding = ${JSON.stringify('x'.repeat(sourceBytes))};`,
          '',
        ]
          .filter(Boolean)
          .join('\n');
        await writeFile(path.join(fixture, name), content);
        files[name] = createHash('sha256').update(content).digest('hex');
      }),
    );
  }
  return {
    count,
    sourceBytes,
    graph: 'Binary tree with hashbang + use client directive; exported sum is N*(N-1)/2',
    files,
    sha256: createHash('sha256')
      .update(JSON.stringify(Object.entries(files).sort()))
      .digest('hex'),
  };
}
