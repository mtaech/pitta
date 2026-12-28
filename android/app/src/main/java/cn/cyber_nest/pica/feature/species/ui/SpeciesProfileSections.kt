package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesDetail
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesEntry
import cn.cyber_nest.pica.ui.theme.PicaSpace

/**
 * 详情里由后端物种档案（ADR 0013）驱动的区块：简介 + AVONET 性状。
 *
 * 两个数据源各自可能缺失，缺哪块不渲染哪块；什么都没有时本组合件不占版面。
 * 间距由本组件内部管理，调用方不需要在空态时补空格。
 */
@Composable
internal fun SpeciesProfileSections(
    entry: PlumeSpeciesEntry?,
    detail: PlumeSpeciesDetail?,
    modifier: Modifier = Modifier
) {
    val profile = (detail?.entry ?: entry)?.profile
    val intro = profile?.intro?.takeIf { it.text.isNotBlank() }
    val traits = profile?.traits?.takeIf { it.hasDisplayableContent() }
    if (intro == null && traits == null) return

    Column(modifier = modifier.fillMaxWidth()) {
        if (intro != null) {
            Spacer(Modifier.height(PicaSpace.lg))
            SpeciesIntroSection(intro = intro)
        }
        if (traits != null) {
            Spacer(Modifier.height(PicaSpace.lg))
            SpeciesTraitsSection(traits = traits)
        }
    }
}
