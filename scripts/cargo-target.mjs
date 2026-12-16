// Where Cargo puts its output: the crate's own `target/` unless a Cargo config
// or `CARGO_TARGET_DIR` moves it, as a target directory shared between
// projects does (a Mac's `~/Documents/Files/.cargo/config.toml`).
import { spawnSync } from "node:child_process";

/** Cargo's target directory for the crate at `root`. */
export function cargoTargetDir(root) {
  const result = spawnSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    shell: process.platform === "win32",
  });
  if (result.status !== 0) {
    throw new Error(`cargo metadata failed in ${root}: ${result.stderr}`);
  }
  return JSON.parse(result.stdout).target_directory;
}
