import 'dart:convert';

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
      securityLimits: xberg.SecurityLimits(maxArchiveSize: BigInt.from(-1)),
    );

    await expectLater(
      xberg.XbergBridge.extract(input, config: config),
      throwsA(
        isA<RangeError>().having(
          (error) => error.message,
          'message',
          contains('max_archive_size'),
        ),
      ),
    );
  });
}
