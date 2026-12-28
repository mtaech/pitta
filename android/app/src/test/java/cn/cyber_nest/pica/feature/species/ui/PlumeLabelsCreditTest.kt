package cn.cyber_nest.pica.feature.species.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 配图署名格式：attribution 与 license 都是 CC 强制项。
 * iNaturalist 的 attribution 往往已含 "(CC BY)"，此时不再重复追加 cc-by。
 */
class PlumeLabelsCreditTest {

    @Test
    fun attributionAlreadyMentionsLicense_keepsAttributionOnly() {
        assertEquals(
            "(c) Jagdish Singh Negi, some rights reserved (CC BY)",
            PlumeLabels.imageCredit("(c) Jagdish Singh Negi, some rights reserved (CC BY)", "cc-by")
        )
        assertEquals("no rights reserved", PlumeLabels.imageCredit("no rights reserved", null))
        assertEquals(
            "(c) somebody (CC BY-SA 4.0)",
            PlumeLabels.imageCredit("(c) somebody (CC BY-SA 4.0)", "cc-by-sa")
        )
    }

    @Test
    fun attributionWithoutLicense_appendsCode() {
        assertEquals("(c) 某人 / cc-by", PlumeLabels.imageCredit("(c) 某人", "cc-by"))
    }

    @Test
    fun missingOneSide_fallsBackToTheOther() {
        assertEquals("cc0", PlumeLabels.imageCredit(null, "cc0"))
        assertEquals("(c) 某人", PlumeLabels.imageCredit("(c) 某人", "  "))
    }

    @Test
    fun bothMissing_returnsNull() {
        assertNull(PlumeLabels.imageCredit(null, null))
        assertNull(PlumeLabels.imageCredit("   ", ""))
    }
}
