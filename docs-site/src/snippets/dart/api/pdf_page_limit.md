```dart title="Dart"
import 'package:xberg/xberg.dart';

/// Call `await RustLib.init()` once at application startup before using this helper.
Future<ExtractionResult> previewPDF(String path) {
  final input = ExtractInput(kind: ExtractInputKind.uri, uri: path);
  return XbergBridge.extractWithInputOptions(
    ExtractInputWithOptions(input: input, pdfPageLimit: 2),
  );
}
```
