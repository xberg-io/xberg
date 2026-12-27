import 'package:test/test.dart';
import 'package:xberg/xberg.dart' as xberg;

void main() {
  setUpAll(() => xberg.RustLib.init());
  tearDownAll(xberg.RustLib.dispose);

  test('an ExtractionConfig with no arguments is the default', () async {
    final fromEmptyJson = await xberg.createExtractionConfigFromJson(
      json: '{}',
    );

    expect(xberg.ExtractionConfig(), equals(fromEmptyJson));
  });
}
