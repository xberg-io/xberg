import 'dart:io';

import 'package:test/test.dart';
import 'package:xberg/xberg.dart' as xberg;

void main() {
  test('pdfPageLimit reaches the native PDF extractor', () async {
    await xberg.RustLib.init();
    addTearDown(xberg.RustLib.dispose);
    final bytes = await File(
      '../../fixtures/repros/blank-page-coverage/empty-middle.pdf',
    ).readAsBytes();
    final input = xberg.ExtractInput(
      kind: xberg.ExtractInputKind.bytes,
      bytes: bytes,
      mimeType: 'application/pdf',
    );
    final limited = xberg.ExtractInput(
      kind: xberg.ExtractInputKind.bytes,
      bytes: bytes,
      mimeType: 'application/pdf',
      pdfPageLimit: 2,
    );
    final config = await xberg.createExtractionConfigFromJson(
      json: '{"ocr_mode":{"mode":"disabled"},"use_cache":false}',
    );
    final preview = await xberg.XbergBridge.extract(limited, config: config);
    expect(preview.errors, isEmpty);
    expect(preview.results.single.content, contains('First page body'));
    expect(preview.results.single.content, isNot(contains('Last page body')));
    expect(preview.results.single.counts.pages, BigInt.from(3));
    final full = await xberg.XbergBridge.extract(input, config: config);
    expect(full.results.single.content, contains('Last page body'));
  });
}
