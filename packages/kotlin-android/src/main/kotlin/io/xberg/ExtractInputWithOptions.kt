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
 * Use [Xberg.extractBatchWithInputOptionsJson] for per-input PDF page limits.
 */
@com.fasterxml.jackson.annotation.JsonIgnoreProperties(ignoreUnknown = true)
data class ExtractInputWithOptions(
    /** The bytes or URI input, including its existing file overrides. */
    val input: ExtractInput = ExtractInput(),
    /** Override the existing native PDF layout setting for this input. */
    val useLayoutForMarkdown: Boolean? = null,
)
