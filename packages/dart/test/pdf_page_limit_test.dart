import 'dart:io';

import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';
import 'package:test/test.dart';
import 'package:xberg/xberg.dart' as xberg;

void main() {
  test(
    'the current bridge rejects the previous native wire hash during initialization',
    () async {
      final fixture = await Directory.systemTemp.createTemp('xberg-old-bridge');
      addTearDown(() => fixture.delete(recursive: true));
      // The first FRB call reads this symbol from the native library. This
      // fixture advertises the hash emitted by the previous two-field bridge.
      final source = await File('${fixture.path}/old_bridge.c').writeAsString(
        '#include <stdint.h>\n'
        'int32_t frb_get_rust_content_hash(void) { return 1565198995; }\n',
      );
      final library = '${fixture.path}/old_bridge.so';
      final build = await Process.run(Platform.environment['CC'] ?? 'cc', [
        '-shared',
        '-fPIC',
        source.path,
        '-o',
        library,
      ]);
      expect(build.exitCode, 0, reason: '${build.stderr}');
      await expectLater(
        xberg.RustLib.init(externalLibrary: ExternalLibrary.open(library)),
        throwsA(
          isA<StateError>().having(
            (error) => error.message,
            'message',
            contains('different from Rust side (1565198995)'),
          ),
        ),
      );
    },
    skip: Platform.isLinux || Platform.isMacOS
        ? false
        : 'The native hash fixture uses a Unix C compiler.',
  );
}
