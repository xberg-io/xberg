import 'dart:convert';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:test/test.dart';
import 'package:xberg/xberg.dart' as xberg;

void main() {
  setUpAll(() => xberg.RustLib.init());
  tearDownAll(xberg.RustLib.dispose);

  test('extract rejects a negative security limit', () async {
    final input = xberg.ExtractInput(
      kind: xberg.ExtractInputKind.bytes,
      bytes: utf8.encode('a'),
      mimeType: 'text/plain',
    );
    final config = xberg.ExtractionConfig(
      securityLimits: xberg.SecurityLimits(
        maxArchiveSize: PlatformInt64Util.from(-1),
      ),
    );

    await expectLater(
      xberg.XbergBridge.extract(input, config: config),
      throwsA(
        isA<ArgumentError>().having(
          (error) => error.message,
          'message',
          'SecurityLimits.max_archive_size is outside the valid usize range',
        ),
      ),
    );
  });
}
