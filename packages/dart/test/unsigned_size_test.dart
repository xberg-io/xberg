import 'dart:convert';
import 'dart:ffi' show IntPtr, sizeOf;

import 'package:test/test.dart';
import 'package:xberg/xberg.dart' as xberg;

void main() {
  setUpAll(() => xberg.RustLib.init());
  tearDownAll(xberg.RustLib.dispose);

  final values = <BigInt>[
    (BigInt.one << 53) + BigInt.one,
    BigInt.one << 63,
    (BigInt.one << 64) - BigInt.one,
  ];

  test(
    'ArchiveMetadata totalSize round-trips full-width u64 values through Rust',
    () async {
      for (final value in values) {
        final metadata = await xberg.createArchiveMetadataFromJson(
          json:
              '{"format":"","file_count":0,"file_list":[],"total_size":$value}',
        );
        expect(metadata.totalSize, value, reason: 'total_size=$value');
      }
    },
  );

  test(
    'SecurityLimits maxContentSize round-trips and extracts with full-width native usize values',
    () async {
      for (final value in values) {
        final roundTrip = await xberg.createSecurityLimitsFromJson(
          json: '{"max_content_size":$value}',
        );
        expect(
          roundTrip.maxContentSize,
          value,
          reason: 'max_content_size=$value',
        );

        final result = await xberg.XbergBridge.extract(
          xberg.ExtractInput(
            kind: xberg.ExtractInputKind.bytes,
            bytes: utf8.encode('small plain text'),
            mimeType: 'text/plain',
          ),
          config: xberg.ExtractionConfig(
            securityLimits: xberg.SecurityLimits(maxContentSize: value),
          ),
        );
        expect(result.results, hasLength(1), reason: 'max_content_size=$value');
        expect(result.results.single.content, contains('small plain text'));
      }
    },
    skip: sizeOf<IntPtr>() == 8 ? false : 'full-width usize round trips require a 64-bit native target; narrow-target range behavior is a separate gate',
  );

  test('maxContentSize rejects negative and wider-than-u64 values with its field name', () async {
    final input = xberg.ExtractInput(
      kind: xberg.ExtractInputKind.bytes,
      bytes: utf8.encode('small plain text'),
      mimeType: 'text/plain',
    );

    for (final value in [BigInt.from(-1), BigInt.one << 64]) {
      final config = xberg.ExtractionConfig(
        securityLimits: xberg.SecurityLimits(maxContentSize: value),
      );
      await expectLater(
        xberg.XbergBridge.extract(input, config: config),
        throwsA(
          isA<RangeError>().having(
            (error) => error.message,
            'message',
            contains('max_content_size'),
          ),
        ),
        reason: 'max_content_size=$value',
      );
    }
  });
}
