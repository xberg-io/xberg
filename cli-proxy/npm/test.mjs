import assert from "node:assert/strict";
import { test } from "node:test";

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import {
  bundledPackageNames,
  glibcTooOld,
  hostGnuUsable,
  install,
  isInstalled,
  isMusl,
  isNonCliArtifact,
  preferMusl,
  resolveBundledBinary,
  safeExtract,
  selectArchiveName,
  targetTriple,
} from "./install.js";

const TRIPLE = "aarch64-apple-darwin";

test("isNonCliArtifact rejects bindings/native-lib/bottle artifacts", () => {
  const rejected = [
    "html-to-markdown-rs-ffi-v3.6.18-aarch64-apple-darwin.tar.gz",
    "liter_llm_ffi-v1.7.4-aarch64-apple-darwin.tar.gz",
    "libliter_llm_nif-v1.7.4-nif-2.17-aarch64-apple-darwin.so.tar.gz",
    "libtree_sitter_language_pack_nif-v1.9.1-nif-2.16-aarch64-apple-darwin.so.tar.gz",
    "xberg-0.1.0.bottle.tar.gz",
    "foo.dylib.tar.gz",
    "foo.dll.zip",
    "Foo.artifactbundle.zip",
    "xberg-node-darwin-arm64.tar.gz",
    "xberg-1.0-cp312-napi.whl",
  ];
  for (const name of rejected) {
    assert.equal(isNonCliArtifact(name), true, `should reject ${name}`);
  }
});

test("isNonCliArtifact accepts standalone CLI archives", () => {
  for (const name of [
    "xberg-cli-aarch64-apple-darwin.tar.gz",
    "cli-aarch64-apple-darwin.tar.gz",
    "liter-llm-1.7.4-aarch64-apple-darwin.tar.gz",
  ]) {
    assert.equal(isNonCliArtifact(name), false, `should accept ${name}`);
  }
});

test("selectArchiveName picks the cli archive over an ffi archive", () => {
  const names = [
    "html-to-markdown-rs-ffi-v3.6.18-aarch64-apple-darwin.tar.gz",
    "cli-aarch64-apple-darwin.tar.gz",
    "cli-x86_64-apple-darwin.tar.gz",
  ];
  assert.equal(selectArchiveName(names, TRIPLE), "cli-aarch64-apple-darwin.tar.gz");
});

test("selectArchiveName prefers a bin-name/cli archive among survivors", () => {
  const names = ["xberg-1.0.0-aarch64-apple-darwin.tar.gz", "xberg-cli-aarch64-apple-darwin.tar.gz"];
  assert.equal(selectArchiveName(names, TRIPLE), "xberg-cli-aarch64-apple-darwin.tar.gz");
});

test("selectArchiveName returns null when only non-CLI artifacts exist", () => {
  const names = ["crawlberg-ffi-v0.3.0-aarch64-apple-darwin.tar.gz", "libfoo-nif-2.17-aarch64-apple-darwin.so.tar.gz"];
  assert.equal(selectArchiveName(names, TRIPLE), null);
});

const HERE = path.dirname(new URL(import.meta.url).pathname);

function fakePlatformPackage(root, name, binaryName) {
  const dir = path.join(root, "node_modules", ...name.split("/"));
  fs.mkdirSync(path.join(dir, "bin"), { recursive: true });
  fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify({ name, version: "0.0.0" }));
  const binary = path.join(dir, "bin", binaryName);
  fs.writeFileSync(binary, '#!/bin/sh\necho bundled-binary "$@"\n');
  fs.chmodSync(binary, 0o755);
  return binary;
}

test("bundledPackageNames orders the host libc first on linux and is empty for unknown platforms", () => {
  const scope = "@xberg-io/xberg-cli";
  assert.deepEqual(bundledPackageNames("linux", "x64", false), [`${scope}-linux-x64-gnu`, `${scope}-linux-x64-musl`]);
  assert.deepEqual(bundledPackageNames("linux", "x64", true), [`${scope}-linux-x64-musl`, `${scope}-linux-x64-gnu`]);
  assert.deepEqual(bundledPackageNames("darwin", "arm64", false), [`${scope}-darwin-arm64`]);
  assert.deepEqual(bundledPackageNames("win32", "x64", false), [`${scope}-win32-x64`]);
  assert.deepEqual(bundledPackageNames("freebsd", "x64", false), []);
});

test("isMusl reads the glibc runtime from the process report", () => {
  assert.equal(isMusl({ platform: "linux", report: () => ({ header: { glibcVersionRuntime: "2.39" } }) }), false);
  assert.equal(isMusl({ platform: "linux", report: () => ({ header: {} }) }), true);
  assert.equal(isMusl({ platform: "darwin", report: () => ({ header: {} }) }), false);
});

test("preferMusl selects the musl build on a glibc older than the GNU binary requires", () => {
  const report = (glibcVersionRuntime) => () => ({ header: glibcVersionRuntime ? { glibcVersionRuntime } : {} });
  assert.equal(preferMusl({ platform: "linux", report: report("2.36") }), true);
  assert.equal(preferMusl({ platform: "linux", report: report("2.39") }), false);
  assert.equal(preferMusl({ platform: "linux", report: report("2.41") }), false);
  assert.equal(preferMusl({ platform: "linux", report: report(undefined) }), true);
  assert.equal(preferMusl({ platform: "darwin", report: report("2.36") }), false);
  assert.equal(glibcTooOld("2.9"), true);
  assert.equal(glibcTooOld("3.0"), false);
  assert.equal(glibcTooOld(undefined), false);
});

test("hostGnuUsable is false only for a glibc older than the GNU binary requires", () => {
  const report = (glibcVersionRuntime) => () => ({ header: glibcVersionRuntime ? { glibcVersionRuntime } : {} });
  assert.equal(hostGnuUsable({ platform: "linux", report: report("2.36") }), false);
  assert.equal(hostGnuUsable({ platform: "linux", report: report("2.39") }), true);
  assert.equal(hostGnuUsable({ platform: "linux", report: report(undefined) }), true);
  assert.equal(hostGnuUsable({ platform: "darwin", report: report("2.36") }), true);
});

test("resolveBundledBinary skips the GNU package when the host glibc is too old for it", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-bundled-"));
  try {
    const gnu = fakePlatformPackage(root, "@xberg-io/xberg-cli-linux-x64-gnu", "xberg");
    const resolve = (id) => {
      const file = path.join(root, "node_modules", ...id.split("/"));
      if (!fs.existsSync(file)) throw new Error(`Cannot find module ${id}`);
      return file;
    };
    assert.equal(resolveBundledBinary({ platform: "linux", arch: "x64", musl: true, gnuUsable: false, resolve }), null);
    assert.equal(resolveBundledBinary({ platform: "linux", arch: "x64", musl: false, gnuUsable: true, resolve }), gnu);
    const musl = fakePlatformPackage(root, "@xberg-io/xberg-cli-linux-x64-musl", "xberg");
    assert.equal(resolveBundledBinary({ platform: "linux", arch: "x64", musl: true, gnuUsable: false, resolve }), musl);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test(
  "safeExtract keeps the musl launcher's xberg.bin and lib/ next to xberg",
  { skip: process.platform === "win32" },
  () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-extract-"));
    try {
      const stage = path.join(root, "src", "xberg-cli-x86_64-unknown-linux-musl");
      fs.mkdirSync(path.join(stage, "lib"), { recursive: true });
      fs.writeFileSync(path.join(stage, "xberg"), "#!/bin/sh\n");
      fs.writeFileSync(path.join(stage, "xberg.bin"), "payload");
      fs.writeFileSync(path.join(stage, "lib", "ld-musl-x86_64.so.1"), "loader");
      const archive = path.join(root, "cli.tar.gz");
      const packed = spawnSync("tar", ["-czf", archive, "-C", path.join(root, "src"), path.basename(stage)]);
      assert.equal(packed.status, 0);
      const dest = path.join(root, "bin");
      fs.mkdirSync(dest);
      safeExtract(archive, "cli.tar.gz", dest);
      assert.equal(fs.readFileSync(path.join(dest, "xberg.bin"), "utf8"), "payload");
      assert.equal(fs.readFileSync(path.join(dest, "lib", "ld-musl-x86_64.so.1"), "utf8"), "loader");
      assert.notEqual(fs.statSync(path.join(dest, "xberg.bin")).mode & 0o111, 0);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
);

test(
  "safeExtract leaves no launcher behind when the payload cannot be installed",
  { skip: process.platform === "win32" },
  () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-extract-"));
    try {
      const stage = path.join(root, "src", "xberg-cli-x86_64-unknown-linux-musl");
      fs.mkdirSync(path.join(stage, "lib"), { recursive: true });
      fs.writeFileSync(path.join(stage, "xberg"), "#!/bin/sh\n");
      fs.writeFileSync(path.join(stage, "xberg.bin"), "payload");
      fs.writeFileSync(path.join(stage, "lib", "ld-musl-x86_64.so.1"), "loader");
      const archive = path.join(root, "cli.tar.gz");
      assert.equal(spawnSync("tar", ["-czf", archive, "-C", path.join(root, "src"), path.basename(stage)]).status, 0);
      const dest = path.join(root, "bin");
      fs.mkdirSync(dest);
      fs.writeFileSync(path.join(dest, "lib"), "a file where the lib directory must go");
      assert.throws(() => safeExtract(archive, "cli.tar.gz", dest));
      assert.equal(fs.existsSync(path.join(dest, "xberg")), false);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
);

function packZip(sourceDir, archive) {
  if (process.platform !== "win32") {
    return spawnSync("zip", ["-qr", archive, path.basename(sourceDir)], { cwd: path.dirname(sourceDir) });
  }
  const script =
    "$ErrorActionPreference='Stop';Compress-Archive -LiteralPath $env:SOURCE -DestinationPath $env:ARCHIVE";
  return spawnSync("powershell", ["-NoProfile", "-NonInteractive", "-Command", script], {
    env: { ...process.env, SOURCE: sourceDir, ARCHIVE: archive },
  });
}

test("safeExtract installs a zip payload from and into paths containing spaces", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg zip extract "));
  try {
    const binName = process.platform === "win32" ? "xberg.exe" : "xberg";
    const stage = path.join(root, "src", "xberg-cli-x86_64-pc-windows-msvc");
    fs.mkdirSync(stage, { recursive: true });
    fs.writeFileSync(path.join(stage, binName), "binary");
    fs.writeFileSync(path.join(stage, "onnxruntime.dll"), "runtime");
    const archive = path.join(root, "cli archive.zip");
    assert.equal(packZip(stage, archive).status, 0);
    const dest = path.join(root, "bin dir");
    fs.mkdirSync(dest);

    assert.equal(safeExtract(archive, "cli archive.zip", dest), path.join(dest, binName));

    assert.equal(fs.readFileSync(path.join(dest, binName), "utf8"), "binary");
    assert.equal(fs.readFileSync(path.join(dest, "onnxruntime.dll"), "utf8"), "runtime");
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

// A stand-in `powershell` that rejects anything after the -Command text and reads the paths from the
// environment, so the Windows zip path is checked on hosts without PowerShell.
const FAKE_POWERSHELL = `#!/bin/sh
[ "$#" -eq 4 ] || exit 3
case "$4" in
  *OpenRead*) exec unzip -Z1 "$XBERG_ARCHIVE" ;;
  *Expand-Archive*) exec unzip -oq "$XBERG_ARCHIVE" -d "$XBERG_DEST" ;;
esac
exit 4
`;

test("safeExtract hands PowerShell its paths through the environment", { skip: process.platform === "win32" }, (t) => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg zip powershell "));
  const originalPath = process.env.PATH;
  try {
    const stage = path.join(root, "src", "xberg-cli-x86_64-pc-windows-msvc");
    fs.mkdirSync(stage, { recursive: true });
    fs.writeFileSync(path.join(stage, "xberg.exe"), "binary");
    const archive = path.join(root, "cli archive.zip");
    assert.equal(packZip(stage, archive).status, 0);
    const dest = path.join(root, "bin dir");
    fs.mkdirSync(dest);
    const tools = path.join(root, "tools");
    fs.mkdirSync(tools);
    fs.writeFileSync(path.join(tools, "powershell"), FAKE_POWERSHELL, { mode: 0o755 });
    process.env.PATH = `${tools}${path.delimiter}${originalPath}`;
    t.mock.method(os, "type", () => "Windows_NT");

    assert.equal(safeExtract(archive, "cli archive.zip", dest), path.join(dest, "xberg.exe"));

    assert.equal(fs.readFileSync(path.join(dest, "xberg.exe"), "utf8"), "binary");
  } finally {
    process.env.PATH = originalPath;
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("selectArchiveName prefers the bundled musl archive over the single-binary binstall archive", () => {
  const triple = "x86_64-unknown-linux-musl";
  const names = [`xberg-cli-binstall-${triple}.tar.gz`, `xberg-cli-${triple}.tar.gz`];
  assert.equal(selectArchiveName(names, triple), `xberg-cli-${triple}.tar.gz`);
  assert.equal(selectArchiveName(names.toReversed(), triple), `xberg-cli-${triple}.tar.gz`);
});

test("resolveBundledBinary returns the platform package binary and skips a missing or empty package", () => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-bundled-"));
  try {
    const musl = fakePlatformPackage(root, "@xberg-io/xberg-cli-linux-x64-musl", "xberg");
    const resolve = (id) => {
      const file = path.join(root, "node_modules", ...id.split("/"));
      if (!fs.existsSync(file)) throw new Error(`Cannot find module ${id}`);
      return file;
    };
    assert.equal(resolveBundledBinary({ platform: "linux", arch: "x64", musl: false, resolve }), musl);
    assert.equal(resolveBundledBinary({ platform: "linux", arch: "arm64", musl: false, resolve }), null);
    assert.equal(resolveBundledBinary({ platform: "darwin", arch: "arm64", musl: false, resolve }), null);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test(
  "the launcher runs the bundled platform package and never reaches the download path",
  { skip: process.platform === "win32" },
  () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-launcher-"));
    try {
      fs.mkdirSync(path.join(root, "bin"));
      fs.copyFileSync(path.join(HERE, "package.json"), path.join(root, "package.json"));
      fs.copyFileSync(path.join(HERE, "bin", "xberg.js"), path.join(root, "bin", "xberg.js"));
      const installSource = fs.readFileSync(path.join(HERE, "install.js"), "utf8");
      const marker = "export async function main() {";
      assert.ok(installSource.includes(marker), "install.js main() signature changed; update this test");
      fs.writeFileSync(
        path.join(root, "install.js"),
        installSource.replace(marker, `${marker}\n  throw new Error("download attempted");`),
      );
      const [pkg] = bundledPackageNames();
      assert.ok(pkg, `no bundled package is defined for ${process.platform}-${process.arch}`);
      fakePlatformPackage(root, pkg, "xberg");

      const result = spawnSync(process.execPath, [path.join(root, "bin", "xberg.js"), "--flag", "x"], {
        encoding: "utf8",
      });
      assert.equal(result.stdout.trim(), "bundled-binary --flag x");
      assert.equal(result.status, 0);
      assert.doesNotMatch(result.stderr, /download/);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
);

test(
  "the launcher sets one malloc magazine on macOS only and keeps a value the user set",
  { skip: process.platform === "win32" },
  () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-launcher-"));
    try {
      fs.mkdirSync(path.join(root, "bin"));
      fs.copyFileSync(path.join(HERE, "package.json"), path.join(root, "package.json"));
      fs.copyFileSync(path.join(HERE, "bin", "xberg.js"), path.join(root, "bin", "xberg.js"));
      fs.copyFileSync(path.join(HERE, "install.js"), path.join(root, "install.js"));
      const [pkg] = bundledPackageNames();
      assert.ok(pkg, `no bundled package is defined for ${process.platform}-${process.arch}`);
      const binary = fakePlatformPackage(root, pkg, "xberg");
      fs.writeFileSync(binary, '#!/bin/sh\nprintf "%s" "${MallocMaxMagazines-<unset>}"\n');

      const launch = (env) =>
        spawnSync(process.execPath, [path.join(root, "bin", "xberg.js")], { encoding: "utf8", env });
      const { MallocMaxMagazines: _ignored, ...inherited } = process.env;

      const unset = launch(inherited);
      assert.equal(unset.status, 0, unset.stderr);
      assert.equal(unset.stdout, process.platform === "darwin" ? "1" : "<unset>");

      for (const preset of ["4", ""]) {
        const kept = launch({ ...inherited, MallocMaxMagazines: preset });
        assert.equal(kept.status, 0, kept.stderr);
        assert.equal(kept.stdout, preset);
      }
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
);

test(
  "the launcher falls through to the download path when no platform package is installed",
  { skip: process.platform === "win32" },
  () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-launcher-"));
    try {
      fs.mkdirSync(path.join(root, "bin"));
      fs.copyFileSync(path.join(HERE, "package.json"), path.join(root, "package.json"));
      fs.copyFileSync(path.join(HERE, "bin", "xberg.js"), path.join(root, "bin", "xberg.js"));
      const installSource = fs.readFileSync(path.join(HERE, "install.js"), "utf8");
      const marker = "export async function main() {";
      fs.writeFileSync(
        path.join(root, "install.js"),
        installSource.replace(marker, `${marker}\n  throw new Error("download attempted");`),
      );
      const result = spawnSync(process.execPath, [path.join(root, "bin", "xberg.js")], { encoding: "utf8" });
      assert.equal(result.status, 1);
      assert.match(result.stderr, /attempting download/);
      assert.match(result.stderr, /download attempted/);
    } finally {
      fs.rmSync(root, { recursive: true, force: true });
    }
  },
);

const TAG = "v9.8.7";

// A package directory, a release archive for this host and a `fetch` serving it, all offline.
function fakeRelease(root, { digest, checksums = true } = {}) {
  const name = `xberg-cli-${targetTriple()}.tar.gz`;
  const stage = path.join(root, "src", "xberg-cli");
  fs.mkdirSync(stage, { recursive: true });
  fs.writeFileSync(path.join(stage, "xberg"), "#!/bin/sh\n");
  fs.writeFileSync(path.join(stage, "libonnxruntime.so"), "runtime");
  fs.symlinkSync("libonnxruntime.so", path.join(stage, "libonnxruntime.so.1"));
  const archive = path.join(root, name);
  assert.equal(spawnSync("tar", ["-czf", archive, "-C", path.join(root, "src"), "xberg-cli"]).status, 0);
  const bytes = fs.readFileSync(archive);

  const packageDir = path.join(root, "package");
  const binDir = path.join(packageDir, "bin");
  fs.mkdirSync(binDir, { recursive: true });
  fs.writeFileSync(path.join(packageDir, "package.json"), JSON.stringify({ version: "9.8.7" }));
  fs.writeFileSync(path.join(binDir, "xberg.js"), "launcher");
  if (checksums) {
    const sha = digest ?? crypto.createHash("sha256").update(bytes).digest("hex");
    fs.writeFileSync(
      path.join(packageDir, "cli-checksums.json"),
      JSON.stringify({ tag: TAG, assets: { [name]: sha } }),
    );
  }

  const urls = [];
  const download = `https://example.invalid/${name}`;
  const release = Buffer.from(JSON.stringify({ tag_name: TAG, assets: [{ name, browser_download_url: download }] }));
  const fetch = (url) => {
    urls.push(url);
    return Promise.resolve(url === download ? bytes : release);
  };
  return { options: { binDir, packageDir, fetch, env: {} }, urls, download };
}

async function withTempDir(run) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "xberg-install-"));
  try {
    await run(root);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
}

test("install downloads its own release and installs the whole payload", { skip: process.platform === "win32" }, () =>
  withTempDir(async (root) => {
    const { options, urls, download } = fakeRelease(root);
    fs.writeFileSync(path.join(options.binDir, "xberg"), "old single-file install");
    fs.chmodSync(path.join(options.binDir, "xberg"), 0o755);
    assert.equal(isInstalled(options), false);

    await install(options);

    assert.deepEqual(urls, [`https://api.github.com/repos/xberg-io/xberg/releases/tags/${TAG}`, download]);
    assert.equal(fs.readFileSync(path.join(options.binDir, "xberg"), "utf8"), "#!/bin/sh\n");
    assert.equal(fs.readFileSync(path.join(options.binDir, "libonnxruntime.so"), "utf8"), "runtime");
    assert.equal(fs.readFileSync(path.join(options.binDir, "libonnxruntime.so.1"), "utf8"), "runtime");
    assert.equal(fs.readFileSync(path.join(options.binDir, "xberg.js"), "utf8"), "launcher");
    assert.equal(isInstalled(options), true);
    assert.equal(isInstalled({ ...options, env: { XBERG_CLI_VERSION: "v1.0.0" } }), false);
  }),
);

test("install refuses a download whose digest differs", { skip: process.platform === "win32" }, () =>
  withTempDir(async (root) => {
    const { options } = fakeRelease(root, { digest: "0".repeat(64) });
    await assert.rejects(install(options), /checksum mismatch/);
    assert.equal(fs.existsSync(path.join(options.binDir, "xberg")), false);
  }),
);

test("install refuses an archive that has no shipped digest", { skip: process.platform === "win32" }, () =>
  withTempDir(async (root) => {
    const { options, urls } = fakeRelease(root);
    fs.writeFileSync(path.join(options.packageDir, "cli-checksums.json"), JSON.stringify({ tag: TAG, assets: {} }));
    await assert.rejects(install(options), /no checksum for /);
    assert.equal(urls.length, 1);
  }),
);

test("install refuses to download without a checksum file", { skip: process.platform === "win32" }, () =>
  withTempDir(async (root) => {
    const { options, urls } = fakeRelease(root, { checksums: false });
    await assert.rejects(install(options), /refusing to download an unverified v9\.8\.7 binary/);
    assert.deepEqual(urls, []);
  }),
);

test("install refuses a version override naming another release", { skip: process.platform === "win32" }, () =>
  withTempDir(async (root) => {
    const { options, urls } = fakeRelease(root);
    await assert.rejects(install({ ...options, env: { XBERG_CLI_VERSION: "v1.0.0" } }), /is refused/);
    assert.deepEqual(urls, []);
  }),
);
