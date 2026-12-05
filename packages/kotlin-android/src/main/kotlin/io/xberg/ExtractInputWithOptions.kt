@file:Suppress(
    "ktlint:standard:trailing-comma-on-call-site",
    "ktlint:standard:trailing-comma-on-declaration-site",
    "ktlint:standard:spacing-between-declarations-with-comments",
    "ktlint:standard:spacing-between-declarations-with-annotations",
    "ktlint:standard:when-entry-bracing",
    "ktlint:standard:blank-line-between-when-conditions",
    "ktlint:standard:blank-line-before-declaration",
    "ktlint:standard:chain-method-continuation",
    "ktlint:standard:annotation",
    "ktlint:standard:max-line-length",
    "ktlint:standard:no-semi",
    "ktlint:standard:statement-wrapping",
    "MaxLineLength",
    "TooManyFunctions",
    "FunctionParameterNaming",
    "LongParameterList",
    "CyclomaticComplexMethod",
    "LongMethod",
    "MagicNumber",
    "NestedBlockDepth",
    "ReturnCount",
    "UnusedParameter",
)

package io.xberg

/**
 * An extraction input with additional per-input options.
 *
 * The contained input retains its existing file overrides. An omitted layout
 * option inherits the batch setting; an explicit boolean selects it for this input.
 * Construct with `Self.new` or `Default` to allow future options to be added.
 */
@com.fasterxml.jackson.annotation.JsonIgnoreProperties(ignoreUnknown = true)
data class ExtractInputWithOptions @com.fasterxml.jackson.annotation.JsonCreator constructor(
    /** The bytes or URI input, including its existing file overrides. */
    val input: ExtractInput = ExtractInput(),
    /** Override the existing native PDF layout setting for this input. */
    val useLayoutForMarkdown: Boolean? = null,
    /**
     * Extract up to this many physical pages (including blank pages) of a PDF input. Must be positive.
     */
    val pdfPageLimit: Long? = null,
) {
    /** Retains the two-argument JVM signature and its default-argument bridge. */
    constructor(input: ExtractInput = ExtractInput(), useLayoutForMarkdown: Boolean? = null) :
        this(input, useLayoutForMarkdown, null)

    /** Copies the original options while preserving the page limit. */
    fun copy(
        input: ExtractInput = this.input,
        useLayoutForMarkdown: Boolean? = this.useLayoutForMarkdown,
    ): ExtractInputWithOptions = ExtractInputWithOptions(input, useLayoutForMarkdown, pdfPageLimit)
}
