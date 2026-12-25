```java title="Java"
import io.xberg.ExtractedDocument;
import io.xberg.ExtractionConfig;
import io.xberg.IPostProcessor;

// process() returns the document; ExtractedDocument is an immutable record,
// so return the input unchanged when there is nothing to replace.
IPostProcessor pdfOnly = new IPostProcessor() {
    @Override
    public String name() {
        return "pdf-only";
    }

    @Override
    public String version() {
        return "1.0.0";
    }

    @Override
    public ExtractedDocument process(ExtractedDocument result, ExtractionConfig config) throws Exception {
        if (!result.mimeType().equals("application/pdf")) {
            return result;
        }
        // Handle PDF-specific processing here.
        return result;
    }

    @Override
    public String processing_stage() throws Exception {
        return "pdf-only";
    }

    @Override
    public boolean should_process(ExtractedDocument _result, ExtractionConfig _config) throws Exception {
        return _result.mimeType().equals("application/pdf");
    }

    @Override
    public long estimated_duration_ms(ExtractedDocument _result) throws Exception {
        return 0;
    }

    @Override
    public int priority() throws Exception {
        return 50;
    }
};
```
