---
id: fixture_csharp_api_find_unmarked_claims_cited_only
language: csharp
target: csharp
requires: []
side_effect: safe
---

find_unmarked_claims excludes cited lines and their footnote definitions. In Rust, install Xberg with `cargo add xberg --features markdown-footnotes`.

```csharp title="C#"
using System;
using Xberg;

var result = XbergConverter.FindUnmarkedClaims("Snow is white.[^1]\n\n[^1]: Weather notes\n");
Console.WriteLine(result.Count);
```
