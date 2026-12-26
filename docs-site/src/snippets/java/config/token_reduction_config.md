```java title="Java"
import io.xberg.ExtractionConfig;
import io.xberg.ReductionLevel;
import io.xberg.TokenReductionOptions;

ExtractionConfig config = ExtractionConfig.builder()
    .withTokenReduction(TokenReductionOptions.builder()
        .withMode(ReductionLevel.MODERATE)
        .withPreserveImportantWords(true)
        .build())
    .build();
```
