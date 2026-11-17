# Rule options DOM: release benchmark

Compare main and the rule-options DOM branch with 100,000 JavaScript modules and **100, 1,000, 10,000, or 100,000 distinct matched-rule combinations**. Every module matches six option-bearing rules: one common rule and one leaf from each of five `oneOf` groups. Filename digits vary the combinations without varying the number of matched rules.

The fixture is a binary import tree, with 32 bytes of padding per module. It uses no loaders, no build cache/incremental compilation, and no bundler minification/tree-shaking. Rspack's rule-combination cache remains enabled. The bundler configuration uses `mode: 'development'`; the **native binding must be built in release mode** for performance measurements.

## Reproduce (Linux, Node 24)

Prepare two separate Rspack checkouts and install their dependencies. In **each** checkout, build matching JS and native artifacts:

```sh
pnpm install --frozen-lockfile
pnpm run build:js
CARGO_BUILD_JOBS=16 RUST_TARGET=x86_64-unknown-linux-gnu pnpm run build:binding:release
```

Use the project-default release profile (opt-level 3, fat LTO, codegen-units 1, build-std). Do not override its optimization settings or substitute a development/debug binding. Stop other benchmark/build processes before measuring. Pass the actual generated native file for each checkout:

```sh
node cases/rule-options-dom/prepare.mjs results/rule-options-release \
  /path/to/main /path/to/main/crates/node_binding/rspack.linux-x64-gnu.node \
  /path/to/current /path/to/current/crates/node_binding/rspack.linux-x64-gnu.node
node cases/rule-options-dom/matrix.mjs results/rule-options-release
```

Preparation snapshots each checkout's `packages/rspack/{dist,compiled,package.json}` and native binding, records its Git revision, links its installed JS dependencies, and generates the fixture. Keep the checkout dependencies unchanged during the run. The worker checks that the loaded native file is the requested snapshot; the matrix verifies JS/native snapshot hashes before and after measurement.

The runner uses eight threads and fresh, serial processes, with one excluded audit per version/scenario followed by five measured rounds. Version order alternates and scenario order rotates. Elapsed time runs from compiler construction through the `compiler.run` callback. Peak RSS is Linux `process.resourceUsage().maxRSS` at that callback (including process initialization). Stats auditing, bundle execution, and compiler close happen after measurement. Results contain medians, ranges, samples, and paired differences.

Audits validate all generated modules, exact rule-combination counts and distribution, the exported sum, and a shared parser getter being read once at initialization. Measured bundles must match their audit hash; cross-version equality is recorded in metadata.

## Recorded release run

[Report and five-round samples](results/release-20261117/report.md) · [Summary](results/release-20261117/summary.json) · [Environment and hashes](results/release-20261117/metadata.json) · [Raw measurements and audits](results/release-20261117/raw)

- Main: `e7a748ec1f692a7bd827be71cbfe68e1c4e3daff`.
- Current: `0677997fec02d30530a2300b12d55665758de1fc`.
- Native release, 8 threads; Node v24.20.0; Intel Xeon Platinum 8336C.
- This is a whole-branch comparison, not an isolated measurement of the cycle-detection commit.

The published runner preserves the measured config and worker. Its fixture path is portable; `prepare.mjs` replaces the original manual snapshot preparation. Published result values and hashes are unchanged; local home paths are sanitized. Generated source files, binaries, bundles, and installed dependencies are not committed.
