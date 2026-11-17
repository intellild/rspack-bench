import { createConfig as baseConfig } from '../noop-loader/config.mjs';

export const scenarios = ['keys-100', 'keys-1000', 'keys-10000', 'keys-100000'];

export function ruleGroupCount(scenario) {
  return Number(scenario.slice('keys-'.length));
}

export function createConfig(job) {
  const config = baseConfig(null, { ...job, noop: false }, { apply() {} });
  config.plugins = [];
  config.output.filename = 'main.cjs';
  config.output.uniqueName = 'rule-options-bench';
  config.optimization.moduleIds = 'named';
  config.optimization.chunkIds = 'named';
  const digits = Math.log10(ruleGroupCount(job.scenario));
  const parserOptions = [
    { exprContextCritical: false },
    { url: true },
    { wrappedContextCritical: false },
  ];
  config.module.rules = [
    { test: /\.js$/, type: 'javascript/auto', parser: { dynamicImportMode: 'lazy' } },
    ...Array.from({ length: 5 }, (_, position) => ({
      oneOf: Array.from({ length: position < 5 - digits ? 1 : 10 }, (_, digit) => ({
        test: position < 5 - digits
          ? /\.js$/
          : new RegExp(`${digit}[0-9]{${4 - position}}\\.js$`),
        parser: { ...parserOptions[position % parserOptions.length] },
      })),
    })),
  ];
  return config;
}
