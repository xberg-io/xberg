```csharp title="C#"
using Xberg;

var config = new ExtractionConfig
{
    TokenReduction = new TokenReductionOptions
    {
        Mode = ReductionLevel.Moderate,              // Off, Light, Moderate, Aggressive or Maximum
        PreserveImportantWords = true
    }
};
```
