package cn.cyber_nest.pica.core.plume

import cn.cyber_nest.pica.core.plume.model.PlumeSighting
import cn.cyber_nest.pica.core.plume.model.SightingVerification
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * 组级 eBird 核验状态的四组合，与 Web 端 verificationBadge() 一致：
 * reviewed&&valid=已审核；reviewed&&!valid=未通过；!reviewed&&!valid=待审核；
 * !reviewed&&valid=不出徽章（最常见）。
 */
class SightingVerificationTest {

    private fun sighting(valid: Boolean, reviewed: Boolean) = PlumeSighting(
        id = 1L,
        subId = "S1",
        source = "ebird",
        species = null,
        rawSpeciesName = "Some bird",
        loc = null,
        lat = null,
        lng = null,
        coordPrecision = "city",
        region = null,
        obsDt = "2026-10-18 09:00",
        howMany = null,
        isNotable = false,
        obsValid = valid,
        obsReviewed = reviewed,
    )

    @Test
    fun reviewedAndValid_isReviewed() {
        assertEquals(SightingVerification.REVIEWED_OK, sighting(true, true).verification)
        assertEquals("已审核", SightingVerification.REVIEWED_OK.label)
    }

    @Test
    fun reviewedButInvalid_isRejected() {
        assertEquals(SightingVerification.REVIEWED_REJECTED, sighting(false, true).verification)
        assertEquals("未通过", SightingVerification.REVIEWED_REJECTED.label)
    }

    @Test
    fun notReviewedAndInvalid_isPending() {
        assertEquals(SightingVerification.PENDING, sighting(false, false).verification)
        assertEquals("待审核", SightingVerification.PENDING.label)
    }

    @Test
    fun validButNotReviewed_hasNoBadge() {
        assertNull(sighting(true, false).verification)
    }
}
