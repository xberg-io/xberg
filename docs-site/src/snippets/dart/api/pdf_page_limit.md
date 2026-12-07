```dart title="Dart"
import 'package:xberg/xberg.dart';

Future<void> main() async {
  await RustLib.init();
  const input = ExtractInput(kind: ExtractInputKind.uri, uri: 'document.pdf');
  final result = await XbergBridge.extractWithInputOptions(
    const ExtractInputWithOptions(input: input, pdfPageLimit: 2),
  );
  print(result.results[0].content);
}
```
