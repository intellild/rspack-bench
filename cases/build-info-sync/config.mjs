import assert from 'node:assert/strict';
import { realpathSync } from 'node:fs';
import path from 'node:path';

export const scenarios = [
  'control',
  'early-cache-sync',
  'heavy-reads',
  'hook-churn-unread',
  'loader-commit-readonly',
  'loader-commit-partial',
];

const loadersDir = path.join(import.meta.dirname, 'loaders');
const seedLoader = path.join(loadersDir, 'seed-loader.cjs');
const readOnlyLoader = path.join(loadersDir, 'read-only-loader.cjs');
const partialWriteLoader = path.join(loadersDir, 'partial-write-loader.cjs');

export function createConfig(job, rspackPkg, tracker) {
  const { experiments } = rspackPkg;
  const plugins = [new experiments.RslibPlugin()];
  const isLoaderScenario =
    job.scenario === 'loader-commit-readonly' ||
    job.scenario === 'loader-commit-partial';

  if (job.scenario === 'control') {
    plugins.push({
      apply(compiler) {
        const { NormalModule } = compiler.rspack;
        let builtCount = 0;
        let succeededCount = 0;
        let finishMakeCount = 0;
        compiler.hooks.compilation.tap('BuildInfoBenchControl', (compilation) => {
          compilation.hooks.buildModule.tap('BuildInfoBenchControl', (module) => {
            if (module instanceof NormalModule && module.resource) {
              builtCount++;
            }
          });
          compilation.hooks.succeedModule.tap('BuildInfoBenchControl', (module) => {
            if (module instanceof NormalModule && module.resource) {
              succeededCount++;
            }
          });
        });
        compiler.hooks.finishMake.tap('BuildInfoBenchControl', (compilation) => {
          for (const module of compilation.modules) {
            if (module instanceof NormalModule && module.resource) {
              finishMakeCount++;
            }
          }
          tracker.builtCount = builtCount;
          tracker.succeededCount = succeededCount;
          tracker.finishMakeCount = finishMakeCount;
        });
      },
    });
  } else if (job.scenario === 'early-cache-sync') {
    plugins.push({
      apply(compiler) {
        const { NormalModule } = compiler.rspack;
        let builtCount = 0;
        let syncedInSucceed = 0;
        let syncedInFinishMake = 0;
        let preservedIdentityCount = 0;
        const savedTags = job.audit ? new Map() : null;
        compiler.hooks.compilation.tap('BuildInfoBenchEarlySync', (compilation) => {
          compilation.hooks.buildModule.tap('BuildInfoBenchEarlySync', (module) => {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              const tag = { idx: builtCount };
              info.fromHook = 'buildModule';
              info.tag = tag;
              if (savedTags) savedTags.set(module.resource, tag);
              builtCount++;
            }
          });
          compilation.hooks.succeedModule.tap('BuildInfoBenchEarlySync', (module) => {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              if (
                info.hashbang === '#!/usr/bin/env node' &&
                Array.isArray(info.react_directives) &&
                info.react_directives[0] === '"use client"' &&
                info.fromHook === 'buildModule'
              ) {
                syncedInSucceed++;
              }
            }
          });
        });
        compiler.hooks.finishMake.tap('BuildInfoBenchEarlySync', (compilation) => {
          for (const module of compilation.modules) {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              if (
                info.hashbang === '#!/usr/bin/env node' &&
                Array.isArray(info.react_directives) &&
                info.react_directives[0] === '"use client"' &&
                info.fromHook === 'buildModule' &&
                info.tag
              ) {
                syncedInFinishMake++;
                if (savedTags && info.tag === savedTags.get(module.resource)) {
                  preservedIdentityCount++;
                }
              }
            }
          }
          tracker.builtCount = builtCount;
          tracker.syncedInSucceed = syncedInSucceed;
          tracker.syncedInFinishMake = syncedInFinishMake;
          tracker.preservedIdentityCount = savedTags ? preservedIdentityCount : null;
        });
      },
    });
  } else if (job.scenario === 'heavy-reads') {
    plugins.push({
      apply(compiler) {
        const { NormalModule } = compiler.rspack;
        let builtCount = 0;
        let totalReads = 0;
        let totalKeysCount = 0;
        compiler.hooks.compilation.tap('BuildInfoBenchHeavyReads', (compilation) => {
          compilation.hooks.buildModule.tap('BuildInfoBenchHeavyReads', (module) => {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              info.k0 = 'v0';
              info.k1 = 'v1';
              info.k2 = 'v2';
              info.k3 = 3;
              info.k4 = 4;
              info.k5 = true;
              builtCount++;
            }
          });
        });
        compiler.hooks.finishMake.tap('BuildInfoBenchHeavyReads', (compilation) => {
          for (const module of compilation.modules) {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              for (let pass = 0; pass < 5; pass++) {
                if (info.hashbang === '#!/usr/bin/env node') totalReads++;
                if (Array.isArray(info.react_directives)) totalReads++;
                if (info.k0 === 'v0') totalReads++;
                if (info.k1 === 'v1') totalReads++;
                if (info.k2 === 'v2') totalReads++;
                if (info.k3 === 3) totalReads++;
                if (info.k4 === 4) totalReads++;
                if (info.k5 === true) totalReads++;
              }
              totalKeysCount += Object.keys(info).length;
            }
          }
          tracker.builtCount = builtCount;
          tracker.totalReads = totalReads;
          tracker.totalKeysCount = totalKeysCount;
        });
      },
    });
  } else if (job.scenario === 'hook-churn-unread') {
    plugins.push({
      apply(compiler) {
        const { NormalModule } = compiler.rspack;
        let builtCount = 0;
        let succeededCount = 0;
        let finishModulesCount = 0;
        let finishMakeCount = 0;
        compiler.hooks.compilation.tap('BuildInfoBenchHookChurn', (compilation) => {
          compilation.hooks.buildModule.tap('BuildInfoBenchHookChurn', (module) => {
            if (module instanceof NormalModule && module.resource) {
              // Cache buildInfo early without ever reading it in later hooks.
              void module.buildInfo;
              builtCount++;
            }
          });
          compilation.hooks.succeedModule.tap('BuildInfoBenchHookChurn', (module) => {
            if (module instanceof NormalModule && module.resource) {
              succeededCount++;
            }
          });
          compilation.hooks.finishModules.tap('BuildInfoBenchHookChurn', (modules) => {
            for (const module of modules) {
              if (module instanceof NormalModule && module.resource) {
                finishModulesCount++;
              }
            }
            tracker.finishModulesCount = finishModulesCount;
          });
        });
        compiler.hooks.finishMake.tap('BuildInfoBenchHookChurn', (compilation) => {
          for (const module of compilation.modules) {
            if (module instanceof NormalModule && module.resource) {
              finishMakeCount++;
            }
          }
          tracker.builtCount = builtCount;
          tracker.succeededCount = succeededCount;
          tracker.finishMakeCount = finishMakeCount;
        });
      },
    });
  } else if (isLoaderScenario) {
    plugins.push({
      apply(compiler) {
        const { NormalModule } = compiler.rspack;
        const expectedF0 =
          job.scenario === 'loader-commit-partial' ? 'updated' : 'initial';
        let checkedCount = 0;
        compiler.hooks.finishMake.tap('BuildInfoBenchLoaderCommit', (compilation) => {
          for (const module of compilation.modules) {
            if (module instanceof NormalModule && module.resource) {
              const info = module.buildInfo;
              if (
                info.f0 === expectedF0 &&
                info.f3 === 42 &&
                Array.isArray(info.react_directives) &&
                info.react_directives[0] === '"use client"'
              ) {
                checkedCount++;
              }
            }
          }
          tracker.checkedCount = checkedCount;
        });
      },
    });
  } else {
    assert.fail(`Unknown scenario: ${job.scenario}`);
  }

  const rules = isLoaderScenario
    ? [
        {
          test: /\.js$/,
          type: 'javascript/auto',
          use: [
            job.scenario === 'loader-commit-partial'
              ? partialWriteLoader
              : readOnlyLoader,
            {
              loader: 'builtin:swc-loader',
              options: {
                jsc: {
                  parser: { syntax: 'ecmascript' },
                  target: 'es2022',
                },
              },
            },
            seedLoader,
          ],
        },
      ]
    : [
        {
          test: /\.js$/,
          type: 'javascript/auto',
        },
      ];

  return {
    context: realpathSync(job.fixture),
    entry: './module-00000.js',
    mode: 'development',
    devtool: false,
    cache: isLoaderScenario,
    experiments: {
      incremental: false,
      parallelLoader: false,
    },
    output: {
      path: job.output,
      filename: 'main.cjs',
      iife: false,
      library: { type: 'commonjs2' },
      clean: true,
    },
    module: { rules },
    plugins,
    optimization: {
      minimize: false,
      moduleIds: 'named',
      chunkIds: 'named',
      splitChunks: false,
      runtimeChunk: false,
      usedExports: false,
      sideEffects: false,
      concatenateModules: false,
    },
    stats: false,
  };
}
