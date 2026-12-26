// Loads a built Dart server native through the package bridge and extracts a
// known fixture.
//
// Usage: dart run bin/smoke_test_dart_native.dart <library> <fixture> <expected-substring>
import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:xberg/xberg.dart';

Future<void> main(List<String> args) async {
  if (args.length != 3) {
    stderr.writeln('usage: smoke_test_dart_native <library> <fixture> <expected-substring>');
    exit(2);
  }
  await RustLib.init(externalLibrary: ExternalLibrary.open(args[0]));
  final output = await XbergBridge.extract(ExtractInput(kind: ExtractInputKind.uri, uri: args[1]));
  if (output.results.isEmpty || !output.results.first.content.contains(args[2])) {
    stderr.writeln('SMOKE TEST FAILED: "${args[2]}" not found in the extraction of ${args[1]}');
    exit(1);
  }
  stdout.writeln('SMOKE TEST PASSED: found "${args[2]}" in extracted content');
  exit(0);
}
