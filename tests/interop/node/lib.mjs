// Starts and stops the programs of the interop tests.
import { spawn, spawnSync } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "../../..");
const suffix = process.platform === "win32" ? ".exe" : "";

export const ACTL = process.env.ACTL ?? join(root, `target/debug/actl${suffix}`);
export const PEERS = process.env.PEERS ?? join(here, "../peers/target/debug");
export const ACPX = join(here, "node_modules/.bin/acpx");
export const TCK = process.env.A2A_TCK;
export const TCK_SCRIPT = join(here, "../tck-script.toml");

/** Runs `actl` to its end. */
export function actl(...args) {
  const done = spawnSync(ACTL, args, { encoding: "utf8", timeout: 120_000 });
  return { code: done.status, out: done.stdout, err: done.stderr };
}

/** The results of `actl check`, by id. */
export function check(...args) {
  const { out, err } = actl("check", "--format", "json", "--timeout", "30s", ...args);
  const report = JSON.parse(out || "{}");
  if (!report.checks) throw new Error(`the check did not run: ${out} ${err}`);
  const failed = report.checks.filter((c) => c.status === "fail");
  return { failed: failed.map((c) => c.id).sort(), report };
}

/** Starts a program and gives the first line that it prints. */
export async function start(t, command, args, options = {}) {
  const child = spawn(command, args, { stdio: ["ignore", "pipe", "inherit"], ...options });
  t.after(() => child.kill());
  for await (const line of createInterface({ input: child.stdout })) return line;
  throw new Error(`${command} ended before it was ready`);
}

/** Starts the mock of a protocol and gives its URLs. */
export async function mock(t, ...args) {
  return JSON.parse(await start(t, ACTL, ["mock", ...args])).urls;
}

/** Serves an app on a free port and gives its address. */
export function serve(t, app) {
  return new Promise((resolve) => {
    const server = app.listen(0, "127.0.0.1", () => {
      t.after(() => {
        server.closeAllConnections();
        server.close();
      });
      resolve(`http://127.0.0.1:${server.address().port}`);
    });
  });
}

export function run(command, args, options = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "pipe", "pipe"], ...options });
    let out = "";
    child.stdout.on("data", (d) => (out += d));
    child.stderr.on("data", (d) => (out += d));
    child.on("error", reject);
    child.on("close", (code) => resolve({ code, out }));
  });
}
