package cn.cyber_nest.pica.feature.record

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class InputTagsTest {

    @Test fun tappingSameTagTwiceAddsItOnlyOnceAndThenRemovesIt() {
        val first = InputTags.toggle("", "幼鸟乞食", NOTES_TAG_SEPARATOR)
        assertEquals("幼鸟乞食", first)
        val second = InputTags.toggle(first, "幼鸟乞食", NOTES_TAG_SEPARATOR)
        assertEquals("", second)
    }

    @Test fun repeatedTapsNeverDuplicateTheTag() {
        var notes = ""
        repeat(5) { notes = InputTags.toggle(notes, "幼鸟乞食", NOTES_TAG_SEPARATOR) }
        assertEquals("幼鸟乞食", notes)
    }

    @Test fun togglingOneTagCollapsesDuplicatesLeftByOlderBuilds() {
        val legacy = "在外面树上 幼鸟乞食 幼鸟乞食 幼鸟乞食 幼鸟乞食"
        assertEquals("在外面树上", InputTags.toggle(legacy, "幼鸟乞食", NOTES_TAG_SEPARATOR))
    }

    @Test fun keepsOtherFreeTextAndTagOrder() {
        val notes = InputTags.toggle("在外面树上", "鸣唱", NOTES_TAG_SEPARATOR)
        assertEquals("在外面树上 鸣唱", notes)
        assertEquals("在外面树上 鸣唱 觅食", InputTags.toggle(notes, "觅食", NOTES_TAG_SEPARATOR))
    }

    @Test fun collapsedWhitespaceDoesNotHideASelectedTag() {
        assertTrue(InputTags.contains("鸣唱   觅食", "觅食", NOTES_TAG_SEPARATOR))
        assertFalse(InputTags.contains("鸣唱 觅食", "停栖", NOTES_TAG_SEPARATOR))
    }

    @Test fun locationTagsUseTheirOwnSeparator() {
        val once = InputTags.toggle("奥森南园", "芦苇荡", LOCATION_TAG_SEPARATOR)
        assertEquals("奥森南园 芦苇荡", once)
        assertEquals("奥森南园", InputTags.toggle(once, "芦苇荡", LOCATION_TAG_SEPARATOR))
    }
}
