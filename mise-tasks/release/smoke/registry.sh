#!/usr/bin/env bash
#MISE description="Install a published release from its registry and extract a document: <language> <version> (--list)"
set -euo pipefail

die() {
  echo "release:smoke:registry: $*" >&2
  exit 1
}

languages=(python node wasm ruby rust cli java csharp go elixir php dart c zig swift)

# Release targets of publish.yaml that have no leg, each with the reason.
excluded=(
  "homebrew: a package-manager formula for the CLI, not a language package; the cli leg covers the CLI"
  "scoop: a Windows package-manager manifest for the CLI, not a language package"
  "kotlin: publishes the same Android AAR as kotlin_android"
  "kotlin_android: the AAR ships only Android (bionic) libraries, which a JVM on a plain Linux runner cannot load"
)

if [ "${1:-}" = "--excluded" ]; then
  printf '%s\n' "${excluded[@]}"
  exit 0
fi

if [ "${1:-}" = "--list" ]; then
  printf '%s\n' "${languages[@]}"
  exit 0
fi

usage="usage: registry.sh <language> <version> | --list | --excluded"
language="${1:?$usage}"
version="${2:?$usage}"
version="${version#v}"
# The version is written into generated manifests and source files. ~keep
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || die "not a release version: $version"
grep -qxF "$language" <<<"$(printf '%s\n' "${languages[@]}")" || die "unknown language: $language"

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd -P)"
probes="$root/scripts/ci"
fixture="$probes/fixtures/musl-python-smoke.pdf"
expected="XBERG MUSL SMOKE 490"
[ -f "$fixture" ] || die "smoke-test fixture missing: $fixture"

release="https://github.com/xberg-io/xberg/releases/download/v$version"
work="$(mktemp -d "${TMPDIR:-/tmp}/xberg-smoke.XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$work"

# A registry can serve a new version minutes after the publish job ends. ~keep
retry() {
  local attempt=1 attempts="${XBERG_SMOKE_ATTEMPTS:-15}"
  until "$@"; do
    [ "$attempt" -lt "$attempts" ] || die "still failing after $attempts attempts: $*"
    attempt=$((attempt + 1))
    sleep "${XBERG_SMOKE_DELAY:-60}"
  done
}

require_output() {
  grep -F "$expected" "$1" >/dev/null || die "'$expected' not found in the extraction: $(head -c 2000 "$1")"
}

smoke_python() {
  python3 -m venv venv
  retry venv/bin/pip install --no-cache-dir "xberg==$version"
  venv/bin/python "$probes/smoke_test_python_wheel.py" "$fixture" "$expected"
}

smoke_cli() {
  python3 -m venv venv
  retry venv/bin/pip install --no-cache-dir "xberg-cli==$version"
  venv/bin/xberg --version >version.txt
  grep -F "$version" version.txt >/dev/null || die "expected version $version, got $(cat version.txt)"
  venv/bin/xberg extract "$fixture" >extracted.txt
  require_output extracted.txt
}

smoke_node() {
  retry npm install --no-audit --no-fund "@xberg-io/xberg@$version"
  node "$probes/smoke_test_node_binding.js" "$(node -p 'require.resolve("@xberg-io/xberg")')" "$fixture" "$expected"
}

smoke_wasm() {
  retry npm install --no-audit --no-fund "@xberg-io/xberg-wasm@$version"
  node "$probes/smoke_test_wasm.mjs" node_modules/@xberg-io/xberg-wasm/pkg/web
}

smoke_ruby() {
  export GEM_HOME="$work/gems" GEM_PATH="$work/gems"
  retry gem install --no-document xberg --version "$version"
  ruby "$probes/smoke_test_ruby_gem.rb" "$fixture" "$expected"
}

smoke_rust() {
  mkdir src
  cat >Cargo.toml <<TOML
[package]
name = "xberg-registry-smoke"
version = "0.0.0"
edition = "2024"

[dependencies]
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
xberg = { version = "=$version", default-features = false, features = ["pdf", "tokio-runtime"] }

[workspace]
TOML
  cat >src/main.rs <<'RUST'
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("missing fixture path")?;
    let output = xberg::extract(xberg::ExtractInput::from_uri(path), &Default::default()).await?;
    println!("{}", output.results.first().ok_or("no result")?.content);
    Ok(())
}
RUST
  retry cargo generate-lockfile
  cargo run --release -- "$fixture" >extracted.txt
  require_output extracted.txt
}

smoke_java() {
  cat >pom.xml <<XML
<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>smoke</groupId>
  <artifactId>smoke</artifactId>
  <version>0</version>
  <dependencies>
    <dependency>
      <groupId>io.xberg</groupId>
      <artifactId>xberg</artifactId>
      <version>$version</version>
    </dependency>
  </dependencies>
</project>
XML
  retry mvn -q -U dependency:build-classpath -Dmdep.outputFile="$work/cp.txt"
  classpath="$(cat cp.txt)"
  javac --release 25 --enable-preview -cp "$classpath" -d out "$probes/fixtures/java-smoke/Smoke.java"
  java --enable-preview --enable-native-access=ALL-UNNAMED -cp "out:$classpath" Smoke "$fixture" "$expected"
}

smoke_csharp() {
  cp "$probes/fixtures/csharp-smoke/Program.cs" .
  cat >Smoke.csproj <<XML
<Project Sdk="Microsoft.NET.Sdk">
  <PropertyGroup>
    <OutputType>Exe</OutputType>
    <TargetFramework>net10.0</TargetFramework>
    <Nullable>enable</Nullable>
  </PropertyGroup>
  <ItemGroup>
    <PackageReference Include="XbergIo.Xberg" Version="[$version]" />
  </ItemGroup>
</Project>
XML
  retry dotnet restore --no-cache -r linux-x64
  dotnet build -c Release -r linux-x64 --no-self-contained -o out
  dotnet exec out/Smoke.dll "$fixture" "$expected"
}

smoke_go() {
  # Go puts the major version in the module path from v2 on. ~keep
  module="github.com/xberg-io/xberg/packages/go"
  major="${version%%.*}"
  if [ "$major" -ge 2 ]; then
    module="$module/v$major"
  fi
  cat >main.go <<GO
package main

import (
	"fmt"
	"os"

	xberg "$module"
)

func main() {
	result, err := xberg.Extract(*xberg.ExtractInputFromURI(os.Args[1]), xberg.ExtractionConfig{})
	if err != nil {
		panic(err)
	}
	fmt.Println(result.Results[0].Content)
}
GO
  go mod init smoke
  retry go get "$module@v$version"
  retry go run "$module/cmd/setup"
  go run . "$fixture" >extracted.txt
  require_output extracted.txt
}

smoke_elixir() {
  cat >smoke.exs <<EXS
Mix.install([{:xberg, "== $version"}])
[path] = System.argv()
# A struct literal is expanded when the script compiles, before Mix.install has run.
input = struct!(Xberg.ExtractInput, kind: :uri, uri: path)
{:ok, output} = Xberg.extract(input: input, config: nil)
IO.puts(hd(output.results).content)
EXS
  mix local.hex --force
  mix local.rebar --force
  retry elixir smoke.exs "$fixture" >extracted.txt
  require_output extracted.txt
}

smoke_php() {
  retry sudo pie install "xberg-io/xberg:$version"
  php -r 'exit(extension_loaded("xberg") ? 0 : 1);' || die "PIE installed xberg but PHP does not load it"
  php "$probes/smoke_test_php_extension.php" "$fixture" "$expected"
}

smoke_dart() {
  mkdir bin
  cp "$probes/smoke_test_dart_native.dart" bin/
  cat >pubspec.yaml <<YAML
name: smoke
environment:
  sdk: ">=3.13.0 <4.0.0"
dependencies:
  flutter_rust_bridge: any
  xberg: $version
YAML
  retry dart pub get
  export XDG_CACHE_HOME="$work/cache"
  retry dart run xberg:download_libs
  library="$(find "$XDG_CACHE_HOME" -name libxberg_dart.so | head -n1)"
  [ -n "$library" ] || die "xberg:download_libs placed no libxberg_dart.so under $XDG_CACHE_HOME"
  dart run bin/smoke_test_dart_native.dart "$library" "$fixture" "$expected"
}

smoke_c() {
  retry curl --fail --location --silent --show-error --output xberg-ffi.tar.gz "$release/xberg-ffi-linux-x86_64.tar.gz"
  bash "$probes/smoke-test-ffi.sh" xberg-ffi.tar.gz host
}

smoke_zig() {
  mkdir src
  cat >build.zig.zon <<'ZON'
.{
    .name = .smoke,
    .version = "0.0.0",
    .fingerprint = 0x4946e97a5e3f4a11,
    .minimum_zig_version = "0.17.0",
    .dependencies = .{},
    .paths = .{""},
}
ZON
  cat >build.zig <<'ZIG'
const std = @import("std");

pub fn build(b: *std.Build) void {
    const target = b.standardTargetOptions(.{});
    const optimize = b.standardOptimizeOption(.{});
    const xberg = b.dependency("xberg", .{ .target = target, .optimize = optimize });
    const exe = b.addExecutable(.{
        .name = "smoke",
        .root_module = b.createModule(.{
            .root_source_file = b.path("src/main.zig"),
            .target = target,
            .optimize = optimize,
            .imports = &.{.{ .name = "xberg", .module = xberg.module("xberg") }},
        }),
    });
    const run = b.addRunArtifact(exe);
    b.step("run", "Extract the fixture").dependOn(&run.step);
}
ZIG
  cat >src/main.zig <<ZIG
const std = @import("std");
const xberg = @import("xberg");

pub fn main() !void {
    const output = try xberg.extract("{\"kind\":\"uri\",\"uri\":\"$fixture\"}", "{}");
    defer std.heap.c_allocator.free(output);
    std.debug.print("{s}\n", .{output});
}
ZIG
  retry zig fetch --save=xberg "$release/xberg-zig-v$version.tar.gz"
  zig build run 2>extracted.txt || die "zig build failed: $(cat extracted.txt)"
  require_output extracted.txt
}

smoke_swift() {
  mkdir -p Sources/smoke
  cat >Package.swift <<SWIFT
// swift-tools-version: 6.2
import PackageDescription

let package = Package(
  name: "smoke",
  platforms: [.macOS(.v15)],
  dependencies: [.package(url: "https://github.com/xberg-io/xberg", exact: "$version")],
  targets: [
    .executableTarget(name: "smoke", dependencies: [.product(name: "Xberg", package: "xberg")])
  ]
)
SWIFT
  cat >Sources/smoke/main.swift <<'SWIFT'
import Foundation
import RustBridge
import Xberg

let input = "{\"kind\":\"uri\",\"uri\":\"\(CommandLine.arguments[1])\"}"
let result = try await Xberg.extract(input, "{}")
print(result.results()[0].content().toString())
SWIFT
  retry swift package resolve
  swift run smoke "$fixture" >extracted.txt
  require_output extracted.txt
}

"smoke_$language"
echo "release:smoke:registry: $language $version extracted the fixture"
