package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.plume.model.PlumeAvonetTraits
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.component.PicaMetaRow
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 物种档案（AVONET 性状，CC BY 4.0）。
 *
 * 数值都是种均值、全球口径，不等于中国种群；接口没给的值不显示、不补 0。
 * 强制署名「性状数据：AVONET（CC BY 4.0）」跟着本区块一起出现；
 * inferred / inherited_from 时加一行小字说明，别把推断值当实测值展示。
 */
@Composable
internal fun SpeciesTraitsSection(
    traits: PlumeAvonetTraits,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme

    val metrics = buildList {
        PlumeLabels.number(traits.massG)?.let { add(TraitMetric("体重", it + " g")) }
        PlumeLabels.number(traits.wingMm)?.let { add(TraitMetric("翼长", it + " mm")) }
        PlumeLabels.number(traits.tailMm)?.let { add(TraitMetric("尾长", it + " mm")) }
        PlumeLabels.number(traits.tarsusMm)?.let { add(TraitMetric("跗跖", it + " mm")) }
        PlumeLabels.number(traits.beakLengthMm)?.let { add(TraitMetric("嘴峰", it + " mm")) }
        PlumeLabels.rangeWanKm2(traits.rangeSizeKm2)?.let { add(TraitMetric("分布区", it + " 万 km²")) }
    }
    val textRows = buildList {
        PlumeLabels.habitat(traits.habitat)?.let { add("主生境" to it) }
        PlumeLabels.habitatDensity(traits.habitatDensity)?.let { add("生境密度" to it) }
        PlumeLabels.migration(traits.migration)?.let { add("居留型" to it) }
        PlumeLabels.diet(traits.trophicLevel, traits.trophicNiche)?.let { add("食性" to it) }
        PlumeLabels.primaryLifestyle(traits.primaryLifestyle)?.let { add("生活方式" to it) }
    }
    val inheritedFrom = traits.inheritedFrom?.trim()?.takeIf { it.isNotEmpty() }
    if (metrics.isEmpty() && textRows.isEmpty() && !traits.inferred && inheritedFrom == null) return

    Column(modifier = modifier.fillMaxWidth()) {
        PicaFormSectionHeader(title = "物种档案")
        Spacer(Modifier.height(PicaSpace.sm))

        if (metrics.isNotEmpty()) {
            metrics.chunked(3).forEach { chunk ->
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(PicaSpace.sm)
                ) {
                    chunk.forEach { metric ->
                        TraitMetricTile(
                            label = metric.label,
                            value = metric.value,
                            modifier = Modifier.weight(1f)
                        )
                    }
                    repeat(3 - chunk.size) {
                        Spacer(Modifier.weight(1f))
                    }
                }
                Spacer(Modifier.height(PicaSpace.sm))
            }
            Spacer(Modifier.height(PicaSpace.xs))
        }

        textRows.forEachIndexed { index, row ->
            if (index > 0) Spacer(Modifier.height(PicaSpace.xs))
            PicaMetaRow(label = row.first, value = row.second)
        }

        if (traits.inferred || inheritedFrom != null) {
            Spacer(Modifier.height(PicaSpace.sm))
            val notes = buildList {
                inheritedFrom?.let { add("性状沿用自 " + it) }
                if (traits.inferred) add("部分数值参照近缘种推断")
            }
            Text(
                text = notes.joinToString("  "),
                style = PicaType.Meta,
                color = scheme.outline
            )
        }

        Spacer(Modifier.height(PicaSpace.xs))
        Text(
            text = "性状数据：AVONET（CC BY 4.0）",
            style = PicaType.Micro,
            color = scheme.outline
        )
    }
}

/** 一个体型数值格：小标签在上、数值在下；缺值时不渲染。 */
@Composable
private fun TraitMetricTile(
    label: String,
    value: String,
    modifier: Modifier = Modifier
) {
    val scheme = MaterialTheme.colorScheme
        Surface(
        modifier = modifier,
        shape = PicaShapeCorner4,
        color = scheme.surfaceContainerLow,
        border = BorderStroke(PicaStroke.Hairline, scheme.outlineVariant),
        tonalElevation = 0.dp,
        shadowElevation = 0.dp
    ) {
        Column(modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.sm)) {
            Text(
                text = label,
                style = PicaType.Meta,
                color = scheme.outline
            )
            Spacer(Modifier.height(PicaSpace.xxs))
            Text(
                text = value,
                style = PicaType.TabularBody,
                color = scheme.onSurface
            )
        }
    }
}

private data class TraitMetric(val label: String, val value: String)

/** 档案里是否有任何可展示内容（纯推断说明也算，因为要交代来源）。 */
internal fun PlumeAvonetTraits.hasDisplayableContent(): Boolean =
    hasAnyMetric ||
        PlumeLabels.habitat(habitat) != null ||
        PlumeLabels.habitatDensity(habitatDensity) != null ||
        PlumeLabels.migration(migration) != null ||
        PlumeLabels.diet(trophicLevel, trophicNiche) != null ||
        PlumeLabels.primaryLifestyle(primaryLifestyle) != null ||
        inferred ||
        !inheritedFrom.isNullOrBlank()
