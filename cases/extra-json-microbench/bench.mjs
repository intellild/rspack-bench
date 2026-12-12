import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const caseDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(caseDir, "../..");
const outDir = path.join(repoRoot, "results", "extra-json-microbench");
const targetDir = path.join(repoRoot, "results", "extra-json-microbench-target");

fs.mkdirSync(outDir, { recursive: true });

const configs = [
  {
    name: "preserve_order-mimalloc",
    features: "preserve_order,mimalloc-alloc",
    label: "Real Rspack unified features (serde_json/preserve_order) + mimalloc timing",
  },
  {
    name: "preserve_order-counting",
    features: "preserve_order,counting-alloc",
    label: "Real Rspack unified features (serde_json/preserve_order) + counting allocator",
  },
  {
    name: "btree-mimalloc",
    features: "mimalloc-alloc",
    label: "Control (serde_json BTreeMap without preserve_order) + mimalloc timing",
  },
  {
    name: "btree-counting",
    features: "counting-alloc",
    label: "Control (serde_json BTreeMap without preserve_order) + counting allocator",
  },
];

const hasTaskset = (() => {
  try {
    execFileSync("which", ["taskset"], { stdio: "ignore" });
    return true;
  } catch {
    return false;
  }
})();

const binPath = path.join(targetDir, "release", "extra-json-microbench");
const env = { ...process.env, CARGO_TARGET_DIR: targetDir };

for (const cfg of configs) {
  console.log(`\n=== Building & running ${cfg.name}: ${cfg.label} ===`);
  execFileSync(
    "cargo",
    [
      "build",
      "--release",
      "--no-default-features",
      "--features",
      cfg.features,
    ],
    { cwd: caseDir, env, stdio: "inherit" },
  );

  const cmd = hasTaskset ? "taskset" : binPath;
  const args = hasTaskset ? ["-c", "0-15", binPath] : [];
  const stdout = execFileSync(cmd, args, {
    cwd: caseDir,
    env,
    maxBuffer: 64 * 1024 * 1024,
  });
  const outPath = path.join(outDir, `${cfg.name}.json`);
  fs.writeFileSync(outPath, stdout);
  console.log(`Wrote ${path.relative(repoRoot, outPath)}`);
}

const rustcVersion = execFileSync("rustc", ["--version"], { encoding: "utf8" }).trim();
const metadata = {
  recordedAt: new Date().toISOString(),
  platform: process.platform,
  arch: process.arch,
  cpuModel: os.cpus()[0]?.model ?? "unknown",
  logicalCpus: os.cpus().length,
  totalMemoryGiB: Number((os.totalmem() / 1024 ** 3).toFixed(1)),
  rustcVersion,
  profile: "release (opt-level=3, lto=fat, codegen-units=1, panic=abort)",
  pinning: hasTaskset ? "taskset -c 0-15 (NUMA node 0)" : "none",
  crates: {
    serde_json: "1.0.154",
    "simd-json": "0.17.3",
    halfbrown: "0.4.0",
    "value-trait": "0.12.2",
    hstr: "5.0.0",
    "rustc-hash": "2.1.3",
    mimalloc: "0.1.48",
  },
};
fs.writeFileSync(
  path.join(outDir, "metadata.json"),
  JSON.stringify(metadata, null, 2) + "\n",
);
console.log(`\nCompleted all 4 release micro-bench runs under ${path.relative(repoRoot, outDir)}`);
