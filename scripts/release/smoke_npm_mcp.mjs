// Stage the packaged CLI npm packages as an install would and drive the launcher over MCP stdio.
//
// Usage: node smoke_npm_mcp.mjs <cli-npm-packages dir> [launcher dir (default cli-proxy/npm)]
//
// Builds a node_modules tree holding the wrapper and the platform packages that match this host,
// runs `xberg mcp --transport stdio` through the wrapper's launcher with no network access needed,
// and requires an `initialize` result and a `tools/list` that contains `extract`.
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCOPE = "@xberg-io";
const here = path.dirname(fileURLToPath(import.meta.url));
const [packagesArg, launcherArg] = process.argv.slice(2);
if (!packagesArg) {
  console.error("usage: node smoke_npm_mcp.mjs <cli-npm-packages dir> [launcher dir]");
  process.exit(2);
}
const packages = path.resolve(packagesArg);
const launcher = path.resolve(launcherArg ?? path.join(here, "..", "..", "cli-proxy", "npm"));

const stage = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-npm-smoke-"));
const modules = path.join(stage, "node_modules", SCOPE);
fs.mkdirSync(modules, { recursive: true });
const wrapper = path.join(modules, "xberg-cli");
fs.cpSync(launcher, wrapper, { recursive: true });
fs.copyFileSync(path.join(packages, "root", "package.json"), path.join(wrapper, "package.json"));

const cpu = { x64: "x64", arm64: "arm64" }[process.arch] ?? process.arch;
const prefix = `${process.platform}-${cpu}`;
let staged = 0;
for (const entry of fs.readdirSync(packages)) {
  if (entry === "root" || !entry.startsWith(prefix)) continue;
  fs.cpSync(path.join(packages, entry), path.join(modules, `xberg-cli-${entry}`), { recursive: true });
  staged += 1;
}
if (staged === 0) {
  console.error(`no platform package for ${prefix} under ${packages}`);
  process.exit(1);
}

const env = { ...process.env, XBERG_CLI_VERSION: "offline-smoke-must-not-download" };
const child = spawn(process.execPath, [path.join(wrapper, "bin", "xberg.js"), "mcp", "--transport", "stdio"], {
  cwd: stage,
  env,
  stdio: ["pipe", "pipe", "inherit"],
});

const pending = new Map();
let buffer = "";
child.stdout.on("data", (chunk) => {
  buffer += chunk;
  let newline;
  while ((newline = buffer.indexOf("\n")) >= 0) {
    const line = buffer.slice(0, newline).trim();
    buffer = buffer.slice(newline + 1);
    if (!line) continue;
    let message;
    try {
      message = JSON.parse(line);
    } catch {
      continue;
    }
    pending.get(message.id)?.(message);
  }
});

function request(id, method, params) {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`${method} timed out`)), 60_000);
    pending.set(id, (message) => {
      clearTimeout(timer);
      resolve(message);
    });
    child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  });
}

const exited = new Promise((_, reject) => {
  child.on("exit", (code, signal) => reject(new Error(`launcher exited early (code ${code}, signal ${signal})`)));
});

async function run() {
  const init = await request(1, "initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "npm-smoke", version: "0" },
  });
  if (!init.result) throw new Error(`initialize failed: ${JSON.stringify(init)}`);
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", method: "notifications/initialized" })}\n`);
  const list = await request(2, "tools/list", {});
  const names = (list.result?.tools ?? []).map((tool) => tool.name);
  if (!names.includes("extract")) throw new Error(`tools/list lacks extract: ${JSON.stringify(names)}`);
  console.log(`ok: initialize and tools/list (${names.length} tools, extract present) via ${staged} staged package(s)`);
}

let status = 0;
try {
  await Promise.race([run(), exited]);
} catch (error) {
  console.error(`smoke_npm_mcp: ${error.message}`);
  status = 1;
} finally {
  child.removeAllListeners("exit");
  child.kill();
  fs.rmSync(stage, { recursive: true, force: true });
}
process.exit(status);
