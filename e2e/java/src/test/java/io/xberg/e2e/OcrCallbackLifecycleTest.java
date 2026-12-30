package io.xberg.e2e;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertThrows;
import static org.junit.jupiter.api.Assertions.assertTrue;

import io.xberg.ConfidenceSemantics;
import io.xberg.ExtractInput;
import io.xberg.ExtractInputKind;
import io.xberg.ExtractedDocument;
import io.xberg.ExtractionConfig;
import io.xberg.IOcrBackend;
import io.xberg.Metadata;
import io.xberg.OcrConfig;
import io.xberg.OutputFormat;
import io.xberg.PageOrientationHandling;
import io.xberg.Xberg;
import io.xberg.XbergRsException;
import java.awt.Color;
import java.awt.image.BufferedImage;
import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.util.List;
import java.util.UUID;
import java.util.concurrent.atomic.AtomicInteger;
import javax.imageio.ImageIO;
import org.junit.jupiter.api.Test;

class OcrCallbackLifecycleTest {
    @Test
    void reusedInputInvokesRegisteredBackendOncePerExtractionUntilUnregistered() throws Exception {
        var backend = new CountingOcrBackend("java-ocr-callback-" + UUID.randomUUID());
        var input = ExtractInput.builder()
                .withKind(ExtractInputKind.BYTES)
                .withMimeType("image/png")
                .withBytes(syntheticPng())
                .build();
        var config = ExtractionConfig.builder()
                .withUseCache(false)
                .withOutputFormat(new OutputFormat.Plain())
                .withOcr(OcrConfig.builder().withBackend(backend.name()).withLanguage(List.of("eng")).build())
                .build();

        Xberg.registerOcrBackend(backend);
        try {
            for (int expected = 1; expected <= 2; expected++) {
                var result = Xberg.extract(input, config);
                assertEquals(expected, backend.calls.get(), "each extraction must invoke the callback once");
                assertEquals(1, result.results().size());
                assertEquals(CountingOcrBackend.textFor(expected), result.results().getFirst().content().strip());
            }
        } finally {
            Xberg.unregisterOcrBackend(backend.name());
        }

        var error = assertThrows(XbergRsException.class, () -> Xberg.extract(input, config));
        assertTrue(
                error.getMessage().contains("OCR backend '" + backend.name() + "' not registered"),
                error::getMessage);
        assertEquals(2, backend.calls.get(), "extraction after unregistration must not invoke the callback");
    }

    private static byte[] syntheticPng() throws IOException {
        var image = new BufferedImage(240, 96, BufferedImage.TYPE_INT_RGB);
        var graphics = image.createGraphics();
        try {
            graphics.setColor(Color.WHITE);
            graphics.fillRect(0, 0, image.getWidth(), image.getHeight());
            graphics.setColor(Color.BLACK);
            graphics.drawString("Synthetic OCR input", 24, 48);
        } finally {
            graphics.dispose();
        }
        var bytes = new ByteArrayOutputStream();
        assertTrue(ImageIO.write(image, "png", bytes), "could not encode the synthetic PNG");
        return bytes.toByteArray();
    }

    private static final class CountingOcrBackend implements IOcrBackend {
        private final String name;
        private final AtomicInteger calls = new AtomicInteger();

        private CountingOcrBackend(String name) {
            this.name = name;
        }

        private static String textFor(int invocation) {
            return "The Java OCR callback returned text for invocation " + invocation + ".";
        }

        @Override
        public String name() {
            return name;
        }

        @Override
        public String version() {
            return "1.0.0";
        }

        @Override
        public ExtractedDocument process_image(byte[] imageBytes, OcrConfig config) {
            return ExtractedDocument.builder()
                    .withContent(textFor(calls.incrementAndGet()))
                    .withMimeType("image/png")
                    .withMetadata(Metadata.builder().build())
                    .build();
        }

        @Override
        public String backend_type() {
            return "Custom";
        }

        @Override
        public boolean supports_language(String language) {
            return "eng".equals(language);
        }

        @Override
        public List<String> supported_languages() {
            return List.of("eng");
        }

        @Override
        public List<String> supported_languages_for(OcrConfig config) {
            return supported_languages();
        }

        @Override
        public boolean supports_language_for(OcrConfig config, String language) {
            return supports_language(language);
        }

        @Override
        public boolean supports_table_detection() {
            return false;
        }

        @Override
        public boolean supports_document_processing() {
            return false;
        }

        @Override
        public boolean emits_structured_markdown() {
            return false;
        }

        @Override
        public ConfidenceSemantics confidence_semantics() {
            return ConfidenceSemantics.UNCALIBRATED;
        }

        @Override
        public PageOrientationHandling page_orientation_handling() {
            return PageOrientationHandling.REQUIRES_UPRIGHT;
        }
    }
}
