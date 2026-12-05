package io.xberg;

import com.fasterxml.jackson.annotation.JsonProperty;
import com.fasterxml.jackson.annotation.JsonInclude;
import com.fasterxml.jackson.databind.annotation.JsonDeserialize;
import com.fasterxml.jackson.databind.annotation.JsonPOJOBuilder;
import org.jspecify.annotations.Nullable;

/**
 * An extraction input with additional per-input options.
 *
 * The contained input retains its existing file overrides. An omitted layout
 * option inherits the batch setting; an explicit boolean selects it for this input.
 * Use the builder when specifying per-input options.
 */
@JsonInclude(JsonInclude.Include.NON_ABSENT)
@JsonDeserialize(builder = ExtractInputWithOptions.Builder.class)
public record ExtractInputWithOptions(
    @JsonProperty("input") ExtractInput input,
    @Nullable @JsonProperty("use_layout_for_markdown") Boolean useLayoutForMarkdown,
    @Nullable @JsonProperty("pdf_page_limit") Long pdfPageLimit
) {
    /** Creates an input with the original layout override and no page limit. */
    public ExtractInputWithOptions(ExtractInput input, @Nullable Boolean useLayoutForMarkdown) {
        this(input, useLayoutForMarkdown, null);
    }

    /** Creates a new Builder for constructing instances of this record. */
    public static Builder builder() {
        return new Builder();
    }

    // CPD-OFF
    /** Jackson builder for ExtractInputWithOptions deserialization. */
    @com.fasterxml.jackson.annotation.JsonIgnoreProperties(ignoreUnknown = true)
    @JsonPOJOBuilder(withPrefix = "with", buildMethodName = "build")
    public static final class Builder {

        private ExtractInput input;
        @JsonProperty("use_layout_for_markdown")
        @Nullable private Boolean useLayoutForMarkdown;
        @JsonProperty("pdf_page_limit")
        @Nullable private Long pdfPageLimit;

        /** Sets the input field. */
        @JsonProperty("input")
        public Builder withInput(final ExtractInput value) {
            this.input = value;
            return this;
        }

        /** Sets the useLayoutForMarkdown field. */
        @JsonProperty("use_layout_for_markdown")
        public Builder withUseLayoutForMarkdown(final @Nullable Boolean value) {
            this.useLayoutForMarkdown = value;
            return this;
        }

        @com.fasterxml.jackson.annotation.JsonIgnore
        public Builder withUseLayoutForMarkdown(final boolean value) {
            return withUseLayoutForMarkdown(Boolean.valueOf(value));
        }

        /** Sets the pdfPageLimit field. */
        @JsonProperty("pdf_page_limit")
        public Builder withPdfPageLimit(final @Nullable Long value) {
            this.pdfPageLimit = value;
            return this;
        }

        @com.fasterxml.jackson.annotation.JsonIgnore
        public Builder withPdfPageLimit(final long value) {
            return withPdfPageLimit(Long.valueOf(value));
        }

        /** Constructs a ExtractInputWithOptions instance from the builder's current state. */
        public ExtractInputWithOptions build() {
            return new ExtractInputWithOptions(
                input,
                useLayoutForMarkdown,
                pdfPageLimit
            );
        }
    }
    // CPD-ON
}
