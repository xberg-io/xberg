package io.xberg.e2e;

import io.xberg.ExtractInput;
import io.xberg.ExtractInputWithOptions;
import org.junit.jupiter.api.Test;

import static org.junit.jupiter.api.Assertions.assertTrue;

class ExtractInputOptionsCompatibilityTest {
    @Test
    void existingRecordPatternMatchesBothComponents() {
        var input = ExtractInput.builder().build();
        Object options = new ExtractInputWithOptions(input, false);
        assertTrue(options instanceof ExtractInputWithOptions(var source, var layout)
            && source == input && Boolean.FALSE.equals(layout));
    }
}
