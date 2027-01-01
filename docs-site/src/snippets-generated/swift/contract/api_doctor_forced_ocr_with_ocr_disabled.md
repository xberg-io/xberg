---
id: fixture_swift_api_doctor_forced_ocr_with_ocr_disabled
language: swift
target: swift
requires: []
side_effect: safe
---

The doctor reports a failed OCR configuration check when OCR is forced and disabled.

```swift title="Swift"
import Xberg

let config = #"{"ocr":{"enabled":false},"ocr_mode":{"mode":"force"}}"#
let result = try Xberg.doctor(config)
for check in result.checks where check.name == "config.ocr" {
    print(check.name)
    print(check.message)
    print(check.status.rawValue)
}
```
