```dart title="Dart"
import 'package:xberg/xberg.dart';

Future<void> main() async {
  await RustLib.init();
  final result = await XbergBridge.extract(
    const ExtractInput(
      kind: ExtractInputKind.uri,
      uri: 'document.pdf',
      pdfPageLimit: 2,
    ),
    config: await createExtractionConfigFromJson(json: '{}'),
  );
  print(result.results[0].content);
}
```
