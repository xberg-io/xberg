```java title="Java"
import io.xberg.Xberg;
import io.xberg.ExtractInputKind;
import io.xberg.ExtractedDocument;
import io.xberg.ExtractionConfig;
import io.xberg.ExtractInput;
import io.xberg.ReductionLevel;
import io.xberg.TokenReductionOptions;

ExtractInput input = ExtractInput.builder()
    .withKind(ExtractInputKind.URI)
    .withUri("verbose_document.pdf")
    .build();
ExtractionConfig config = ExtractionConfig.builder()
    .withTokenReduction(TokenReductionOptions.builder()
        .withMode(ReductionLevel.MODERATE)
        .withPreserveImportantWords(true)
        .build())
    .build();

ExtractedDocument full = Xberg.extract(input, ExtractionConfig.builder().build()).results().get(0);
ExtractedDocument reduced = Xberg.extract(input, config).results().get(0);

System.out.println("Full content length: " + full.content().length() + " chars");
System.out.println("Reduced content length: " + reduced.content().length() + " chars");
```
