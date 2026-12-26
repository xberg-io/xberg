import { execFileSync, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import https from "node:https";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const REPO = "xberg-io/xberg";
const BIN_NAME = "xberg";
const PKG_NAME = "xberg-cli";
const VERSION_ENV = "XBERG_CLI_VERSION";
const USER_AGENT = "xberg-cli-npm-proxy";
const CHECKSUMS_NAME = "cli-checksums.json";
const COMPLETE_MARKER = ".xberg-complete";
const LAUNCHER_NAME = "xberg.js";
const TAG_PATTERN = /^v\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$/;

export function targetTriple() {
  const type = os.type();
  const arch = os.arch();

  if (type === "Windows_NT") {
    if (arch === "x64") return "x86_64-pc-windows-msvc";
    throw new Error(`unsupported Windows arch: ${arch}`);
  }
  if (type === "Linux") {
    const libc = preferMusl() ? "musl" : "gnu";
    if (arch === "x64") return `x86_64-unknown-linux-${libc}`;
    if (arch === "arm64") return `aarch64-unknown-linux-${libc}`;
    throw new Error(`unsupported Linux arch: ${arch}`);
  }
  if (type === "Darwin") {
    if (arch === "arm64") return "aarch64-apple-darwin";
    if (arch === "x64")
      throw new Error("Intel macOS (x86_64) is not supported; xberg-io ships Apple Silicon (arm64) builds only");
    throw new Error(`unsupported macOS arch: ${arch}`);
  }
  throw new Error(`unsupported platform: ${type} ${arch}`);
}

function binaryName() {
  return os.type() === "Windows_NT" ? `${BIN_NAME}.exe` : BIN_NAME;
}

const SCOPE_PACKAGE = "@xberg-io/xberg-cli";
const BUNDLED_PLATFORMS = {
  "darwin-arm64": ["darwin-arm64"],
  "win32-x64": ["win32-x64"],
  "win32-arm64": ["win32-arm64"],
  "linux-x64": ["linux-x64-gnu", "linux-x64-musl"],
  "linux-arm64": ["linux-arm64-gnu", "linux-arm64-musl"],
};

export function isMusl({ platform = process.platform, report = () => process.report?.getReport?.() } = {}) {
  if (platform !== "linux") return false;
  try {
    return !report()?.header?.glibcVersionRuntime;
  } catch {
    return false;
  }
}

// The GNU CLI binary references GLIBC_2.39 symbols, so an older glibc (Debian 12 ships 2.36) cannot
// load it; the statically linked musl build runs there.
export const MIN_GNU_GLIBC = [2, 39];

export function glibcTooOld(version, min = MIN_GNU_GLIBC) {
  if (!version) return false;
  const parts = String(version).split(".").map(Number);
  if (parts.some((part) => Number.isNaN(part))) return false;
  for (let i = 0; i < min.length; i++) {
    const have = parts[i] ?? 0;
    if (have !== min[i]) return have < min[i];
  }
  return false;
}

export function preferMusl({ platform = process.platform, report = () => process.report?.getReport?.() } = {}) {
  if (platform !== "linux") return false;
  if (isMusl({ platform, report })) return true;
  try {
    return glibcTooOld(report()?.header?.glibcVersionRuntime);
  } catch {
    return false;
  }
}

// False only when a glibc is detected and is too old for the GNU binary. npm skips the musl package
// on a glibc host, so the GNU package is what it installs there; running it would fail on missing
// GLIBC symbols, so it must be passed over for the musl download.
export function hostGnuUsable({ platform = process.platform, report = () => process.report?.getReport?.() } = {}) {
  if (platform !== "linux") return true;
  try {
    return !glibcTooOld(report()?.header?.glibcVersionRuntime);
  } catch {
    return true;
  }
}

// ~keep Candidate platform packages in preference order. npm installs only the one whose `libc`
// field matches the host, but a manager that ignores `libc` may install both, so the detected libc
// comes first and the other variant is the fallback.
export function bundledPackageNames(platform = process.platform, arch = process.arch, musl = preferMusl({ platform })) {
  const suffixes = BUNDLED_PLATFORMS[`${platform}-${arch}`] ?? [];
  const ordered = musl ? suffixes.toReversed() : suffixes;
  return ordered.map((suffix) => `${SCOPE_PACKAGE}-${suffix}`);
}

// Resolves the binary shipped by the platform package listed in optionalDependencies, so the CLI
// runs with no network access. Returns null when no such package is installed.
export function resolveBundledBinary({
  platform = process.platform,
  arch = process.arch,
  musl = preferMusl({ platform }),
  gnuUsable = hostGnuUsable({ platform }),
  resolve = createRequire(import.meta.url).resolve,
} = {}) {
  for (const name of bundledPackageNames(platform, arch, musl)) {
    if (!gnuUsable && name.endsWith("-gnu")) continue;
    let manifest;
    try {
      manifest = resolve(`${name}/package.json`);
    } catch {
      continue;
    }
    const binary = path.join(path.dirname(manifest), "bin", platform === "win32" ? `${BIN_NAME}.exe` : BIN_NAME);
    if (fs.existsSync(binary)) return binary;
  }
  return null;
}

function httpGetBuffer(url, { headers = {} } = {}, maxRedirects = 5) {
  return new Promise((resolve, reject) => {
    if (maxRedirects < 0) {
      reject(new Error("too many redirects"));
      return;
    }
    if (!/^https:\/\//i.test(url)) {
      reject(new Error(`refusing non-https URL: ${url}`));
      return;
    }
    const req = https.get(url, { headers: { "User-Agent": USER_AGENT, ...headers } }, (res) => {
      if (res.statusCode >= 300 && res.statusCode < 400 && res.headers.location) {
        res.resume();
        const next = res.headers.location;
        if (!/^https:\/\//i.test(next)) {
          return reject(new Error(`refusing non-https redirect to: ${next}`));
        }
        return httpGetBuffer(next, { headers }, maxRedirects - 1).then(resolve, reject);
      }
      if (res.statusCode !== 200) {
        res.resume();
        return reject(new Error(`HTTP ${res.statusCode} for ${url}`));
      }
      const chunks = [];
      res.on("data", (c) => chunks.push(c));
      res.on("end", () => resolve(Buffer.concat(chunks)));
      res.on("error", reject);
    });
    req.on("error", reject);
    req.setTimeout(60000, () => {
      req.destroy();
      reject(new Error(`timeout for ${url}`));
    });
  });
}

export class CliUnavailableError extends Error {
  constructor(message) {
    super(message);
    this.name = "CliUnavailableError";
  }
}

const NON_CLI_PATTERNS = [
  "-ffi",
  "_ffi",
  "ffi-",
  "nif",
  ".so",
  ".dylib",
  ".dll",
  "artifactbundle",
  ".bottle.",
  "bottle",
  "node",
  "wheel",
  ".whl",
  "napi",
];

export function isNonCliArtifact(name) {
  const n = (name || "").toLowerCase();
  return NON_CLI_PATTERNS.some((pat) => n.includes(pat));
}

export function assetScore(name) {
  const n = (name || "").toLowerCase();
  let score = 0;
  if (n.includes("cli")) score += 2;
  if (n.includes(BIN_NAME.toLowerCase())) score += 1;
  if (n.includes("binstall")) score -= 4;
  return score;
}

export function selectArchiveName(names, triple) {
  const survivors = (names || []).filter((name) => {
    const n = (name || "").toLowerCase();
    if (!n.includes(triple)) return false;
    if (!(n.endsWith(".tar.gz") || n.endsWith(".zip"))) return false;
    return !isNonCliArtifact(n);
  });
  if (survivors.length === 0) return null;
  survivors.sort((a, b) => assetScore(b) - assetScore(a));
  return survivors[0];
}

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BIN_DIR = path.join(__dirname, "bin");

// The release job writes this file from the published assets, so a download is only ever checked
// against digests that shipped inside this package.
export function readChecksums(packageDir = __dirname) {
  let text;
  try {
    text = fs.readFileSync(path.join(packageDir, CHECKSUMS_NAME), "utf8");
  } catch (err) {
    if (err.code === "ENOENT") return null;
    throw err;
  }
  const data = JSON.parse(text);
  if (!TAG_PATTERN.test(data?.tag) || typeof data.assets !== "object" || data.assets === null) {
    throw new Error(`malformed ${CHECKSUMS_NAME}`);
  }
  return data;
}

function releaseTag(packageDir, checksums) {
  if (checksums) return checksums.tag;
  const { version } = JSON.parse(fs.readFileSync(path.join(packageDir, "package.json"), "utf8"));
  return `v${version}`;
}

// The marker is written after every file is in place, so an interrupted install, or one that holds
// only the executable without its libraries, is downloaded again.
export function isInstalled({ binDir = BIN_DIR, packageDir = __dirname, env = process.env } = {}) {
  try {
    const tag = releaseTag(packageDir, readChecksums(packageDir));
    if (env[VERSION_ENV] && env[VERSION_ENV] !== tag) return false;
    if (fs.readFileSync(path.join(binDir, COMPLETE_MARKER), "utf8") !== tag) return false;
    const stat = fs.statSync(path.join(binDir, binaryName()));
    return stat.size > 0 && (os.type() === "Windows_NT" || (stat.mode & 0o111) !== 0);
  } catch {
    return false;
  }
}

function verifyDigest(archiveBuf, archiveName, expected) {
  const actual = crypto.createHash("sha256").update(archiveBuf).digest("hex");
  if (actual !== String(expected).toLowerCase()) {
    throw new Error(`checksum mismatch for ${archiveName} (expected ${expected}, got ${actual})`);
  }
  process.stderr.write(`Checksum verified for ${archiveName}.\n`);
}

function isUnsafeEntry(name) {
  const entry = String(name).replace(/\\/g, "/").trim();
  if (!entry) return false;
  if (entry.startsWith("/")) return true;
  if (/^[a-zA-Z]:/.test(entry)) return true;
  if (entry.startsWith("//")) return true;
  return entry.split("/").some((part) => part === "..");
}

function listTarEntries(archivePath) {
  const result = spawnSync("tar", ["-tzf", archivePath]);
  if (result.status !== 0) {
    const stderr = result.stderr ? result.stderr.toString() : "";
    throw new Error(`tar listing failed: ${stderr || result.error}`);
  }
  return result.stdout
    .toString()
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function extractTarGz(archivePath, destDir) {
  const result = spawnSync("tar", ["-xzf", archivePath, "-C", destDir]);
  if (result.status !== 0) {
    const stderr = result.stderr ? result.stderr.toString() : "";
    throw new Error(`tar extraction failed: ${stderr || result.error}`);
  }
}

// `powershell -Command` appends trailing arguments to the command text instead of filling `$args`,
// so paths travel in the environment, where they need no quoting.
function runPowerShell(script, paths) {
  return execFileSync(
    "powershell",
    ["-NoProfile", "-NonInteractive", "-Command", `$ErrorActionPreference='Stop';${script}`],
    { encoding: "utf8", env: { ...process.env, ...paths } },
  );
}

function listZipEntries(archivePath) {
  if (os.type() === "Windows_NT") {
    const out = runPowerShell(
      "Add-Type -AssemblyName System.IO.Compression.FileSystem;" +
        "[System.IO.Compression.ZipFile]::OpenRead($env:XBERG_ARCHIVE).Entries | ForEach-Object { $_.FullName }",
      { XBERG_ARCHIVE: archivePath },
    );
    return out
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
  }
  const result = spawnSync("unzip", ["-Z1", archivePath]);
  if (result.status !== 0) {
    const stderr = result.stderr ? result.stderr.toString() : "";
    throw new Error(`zip listing failed: ${stderr || result.error}`);
  }
  return result.stdout
    .toString()
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean);
}

function extractZip(archivePath, destDir) {
  if (os.type() === "Windows_NT") {
    runPowerShell("Expand-Archive -LiteralPath $env:XBERG_ARCHIVE -DestinationPath $env:XBERG_DEST -Force", {
      XBERG_ARCHIVE: archivePath,
      XBERG_DEST: destDir,
    });
    return;
  }
  const result = spawnSync("unzip", ["-o", archivePath, "-d", destDir]);
  if (result.status !== 0) {
    const stderr = result.stderr ? result.stderr.toString() : "";
    throw new Error(`zip extraction failed: ${stderr || result.error}`);
  }
}

// Breadth first: the shallowest match marks the directory the archive packs its payload in.
function findBinary(dir, name) {
  const queue = [dir];
  for (const current of queue) {
    for (const entry of fs.readdirSync(current, { withFileTypes: true })) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) queue.push(full);
      else if (entry.name === name) return full;
    }
  }
  return null;
}

// Links are materialized as copies, and only of files inside the extracted payload.
function copyPayloadFile(from, to, root) {
  const real = fs.realpathSync(from);
  if (!real.startsWith(root + path.sep) || !fs.statSync(real).isFile()) {
    throw new Error(`refusing archive link leaving the payload: ${path.basename(from)}`);
  }
  fs.rmSync(to, { force: true });
  fs.copyFileSync(real, to);
}

function copyPayload(source, dest, root, skip) {
  for (const entry of fs.readdirSync(source, { withFileTypes: true })) {
    if (entry.name === skip) continue;
    const from = path.join(source, entry.name);
    const to = path.join(dest, entry.name);
    if (entry.isDirectory()) {
      fs.mkdirSync(to, { recursive: true });
      copyPayload(from, to, root);
    } else {
      copyPayloadFile(from, to, root);
    }
  }
}

export function safeExtract(archivePath, archiveName, dest) {
  const isZip = archiveName.toLowerCase().endsWith(".zip");
  const entries = isZip ? listZipEntries(archivePath) : listTarEntries(archivePath);
  for (const entry of entries) {
    if (isUnsafeEntry(entry)) {
      throw new Error(`refusing unsafe archive entry: ${entry}`);
    }
  }

  const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), `${PKG_NAME}-x-`));
  try {
    if (isZip) {
      extractZip(archivePath, tmpDir);
    } else {
      extractTarGz(archivePath, tmpDir);
    }

    const binName = binaryName();
    const extractedBin = findBinary(tmpDir, binName);
    if (!extractedBin) {
      throw new CliUnavailableError(`archive ${archiveName} did not contain expected CLI binary ${binName}`);
    }
    const payloadDir = path.dirname(extractedBin);
    const root = fs.realpathSync(payloadDir);
    if (fs.readdirSync(payloadDir).some((name) => name.toLowerCase() === LAUNCHER_NAME)) {
      throw new Error(`refusing archive entry that would overwrite the launcher: ${LAUNCHER_NAME}`);
    }
    const finalBin = path.join(dest, binName);

    // The binary loads the libraries beside it, and the musl archive's `xberg` is a launcher script
    // that execs `xberg.bin` through `lib/`. It is copied last so that a failure while copying the
    // payload does not leave an executable behind.
    copyPayload(payloadDir, dest, root, binName);
    const musl = path.join(dest, `${binName}.bin`);
    if (os.type() !== "Windows_NT" && fs.existsSync(musl)) fs.chmodSync(musl, 0o755);
    copyPayloadFile(extractedBin, finalBin, root);
    return finalBin;
  } finally {
    fs.rmSync(tmpDir, { recursive: true, force: true });
  }
}

export async function install({
  binDir = BIN_DIR,
  packageDir = __dirname,
  fetch = httpGetBuffer,
  env = process.env,
} = {}) {
  const checksums = readChecksums(packageDir);
  const tag = releaseTag(packageDir, checksums);
  const pinned = env[VERSION_ENV];
  if (pinned && pinned !== tag) {
    throw new Error(
      `${VERSION_ENV}=${pinned} is refused: this package can only verify ${tag}. ` +
        `Install the ${PKG_NAME} version that matches the release you want.`,
    );
  }
  if (isInstalled({ binDir, packageDir, env })) return;
  if (!checksums) {
    throw new Error(`${CHECKSUMS_NAME} is missing from this package; refusing to download an unverified ${tag} binary`);
  }

  const triple = targetTriple();
  const apiUrl = `https://api.github.com/repos/${REPO}/releases/tags/${encodeURIComponent(tag)}`;
  const metadata = await fetch(apiUrl, { headers: { Accept: "application/vnd.github+json" } });
  const release = JSON.parse(metadata.toString("utf8"));
  const assets = Array.isArray(release.assets) ? release.assets : [];
  const chosenName = selectArchiveName(
    assets.map((a) => a.name),
    triple,
  );
  if (!chosenName) {
    throw new CliUnavailableError(`no standalone CLI asset for target triple "${triple}" in ${REPO} release ${tag}`);
  }
  if (!Object.hasOwn(checksums.assets, chosenName)) {
    throw new Error(`no checksum for ${chosenName} in ${CHECKSUMS_NAME}; refusing to install an unverified binary`);
  }
  const archive = assets.find((a) => a.name === chosenName);

  process.stderr.write(`Downloading ${BIN_NAME} ${tag} asset ${archive.name}...\n`);
  const archiveBuf = await fetch(archive.browser_download_url);
  verifyDigest(archiveBuf, archive.name, checksums.assets[chosenName]);

  fs.mkdirSync(binDir, { recursive: true });
  const marker = path.join(binDir, COMPLETE_MARKER);
  fs.rmSync(marker, { force: true });
  const stageDir = fs.mkdtempSync(path.join(os.tmpdir(), `${PKG_NAME}-dl-`));
  try {
    const archivePath = path.join(stageDir, path.basename(archive.name));
    fs.writeFileSync(archivePath, archiveBuf);
    safeExtract(archivePath, archive.name, binDir);
  } finally {
    fs.rmSync(stageDir, { recursive: true, force: true });
  }

  if (os.type() !== "Windows_NT") {
    fs.chmodSync(path.join(binDir, binaryName()), 0o755);
  }
  fs.writeFileSync(marker, tag);
  process.stderr.write(`${BIN_NAME} installed.\n`);
}

export async function main() {
  await install();
}

if (import.meta.url === pathToFileURL(process.argv[1] || "").href) {
  main().catch((err) => {
    process.stderr.write(`Error installing ${BIN_NAME}: ${err.message}\n`);
    process.exit(1);
  });
}
