package io.xberg

import com.fasterxml.jackson.module.kotlin.jacksonObjectMapper
import org.junit.Assert.assertEquals
import org.junit.Test

class XbergScaffoldTest {
    // Round-trips the generated `CacheStats` data class through the Jackson mapping the
    // JNI bridge marshals values with: it fails to compile if the generated constructor
    // loses a parameter or changes a type, and fails at runtime if the class stops being
    // serializable or stops rebuilding an equal value. It proves nothing about the native
    // library -- no tier here loads it, deliberately; see the note on the emitter. Seeded
    // once and never regenerated over, so replace it with a real suite. ~keep
    @Test
    fun cacheStatsRoundTripsThroughItsGeneratedJsonMapping() {
        val original = CacheStats(1L, 1.5, 1.5, 1.5, 1.5)
        val mapper = jacksonObjectMapper()
        val json = mapper.writeValueAsString(original)
        assertEquals(original, mapper.readValue(json, CacheStats::class.java))
    }

    @Test
    fun legacyCopyBridgePreservesThePageLimit() {
        val options = ExtractInputWithOptions(pdfPageLimit = 2)
        val type = ExtractInputWithOptions::class.java
        val bridge = type.getDeclaredMethod(
            "copy\$default", type, ExtractInput::class.java, Boolean::class.javaObjectType,
            Int::class.javaPrimitiveType, Any::class.java,
        )
        assertEquals(options, bridge.invoke(null, options, null, null, 3, null))
    }

    @Test
    fun inputOptionsRoundTripWithThePageLimit() {
        val options = ExtractInputWithOptions(useLayoutForMarkdown = true, pdfPageLimit = 2)
        val mapper = jacksonObjectMapper().setPropertyNamingStrategy(
            com.fasterxml.jackson.databind.PropertyNamingStrategies.SNAKE_CASE,
        )
        val json = mapper.writeValueAsString(options)
        assertEquals(2L, mapper.readTree(json)["pdf_page_limit"].asLong())
        assertEquals(options, mapper.readValue(json, ExtractInputWithOptions::class.java))
    }
}
