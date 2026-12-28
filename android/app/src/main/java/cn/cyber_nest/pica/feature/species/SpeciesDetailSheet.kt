package cn.cyber_nest.pica.feature.species

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Add
import androidx.compose.material.icons.filled.AutoStories
import androidx.compose.material.icons.filled.CalendarMonth
import androidx.compose.material.icons.filled.Info
import androidx.compose.material.icons.filled.Nature
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.SheetState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.database.entity.BirdSpeciesEntity
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesChecklistName
import cn.cyber_nest.pica.core.region.RegionLibrary
import cn.cyber_nest.pica.feature.species.data.SpeciesProfileState
import cn.cyber_nest.pica.feature.species.ui.SpeciesGallerySection
import cn.cyber_nest.pica.feature.species.ui.SpeciesProfileErrorRow
import cn.cyber_nest.pica.feature.species.ui.SpeciesProfileLoadingBar
import cn.cyber_nest.pica.feature.species.ui.SpeciesProfileSections
import cn.cyber_nest.pica.feature.species.ui.SpeciesRecentSection
import cn.cyber_nest.pica.feature.species.ui.SpeciesSoundSection
import cn.cyber_nest.pica.ui.component.PicaBadge
import cn.cyber_nest.pica.ui.component.PicaBadgeStyle
import cn.cyber_nest.pica.ui.component.PicaButton
import cn.cyber_nest.pica.ui.component.PicaButtonVariant
import cn.cyber_nest.pica.ui.component.PicaMonthHeat
import cn.cyber_nest.pica.ui.component.PicaPanel
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.component.picaProtectionColor
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaType
import java.util.Locale

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun SpeciesDetailSheet(
    species: BirdSpeciesEntity,
    sheetState: SheetState,
    onDismiss: () -> Unit,
    onRecordObservation: (BirdSpeciesEntity) -> Unit,
    profileState: SpeciesProfileState = SpeciesProfileState(),
    onRetryProfile: () -> Unit = {}
) {
    val scheme = MaterialTheme.colorScheme
    val monthlyHeat = remember(species.id) {
        RegionLibrary.speciesMonthRecords(species.id)
            .mapIndexed { index, records -> "%02d".format(index + 1) to records }
    }
    val monthlySummary = remember(monthlyHeat) {
        if (monthlyHeat.isEmpty()) {
            ""
        } else {
            val total = monthlyHeat.sumOf { it.second }
            val peak = monthlyHeat.maxBy { it.second }
            String.format(
                Locale.US,
                "全年 %,d 条记录  最密 %d 月 (%,d 条)",
                total,
                peak.first.toInt(),
                peak.second
            )
        }
    }
    val remoteSounds = remember(profileState.detail) {
        profileState.detail?.sounds.orEmpty().filter { it.url.isNotBlank() }
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        shape = PicaSheetShape,
        containerColor = scheme.surface,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .fillMaxHeight(0.92f)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = PicaSpace.lg)
                .navigationBarsPadding()
                .padding(bottom = PicaSpace.xl)
        ) {
            if (profileState.isLoading) {
                SpeciesProfileLoadingBar()
                Spacer(Modifier.height(PicaSpace.md))
            }

            // 档案抬头
            Text(
                text = species.chineseName,
                style = MaterialTheme.typography.headlineMedium,
                fontWeight = FontWeight.Bold,
                color = scheme.onSurface
            )
            Spacer(Modifier.height(PicaSpace.xs))
            Text(
                text = species.scientificName,
                style = MaterialTheme.typography.bodyLarge.copy(fontStyle = FontStyle.Italic),
                color = scheme.onSurfaceVariant
            )
            if (species.englishName.isNotBlank()) {
                Text(
                    text = species.englishName,
                    style = MaterialTheme.typography.bodyMedium,
                    color = scheme.onSurfaceVariant
                )
            }

            Spacer(Modifier.height(PicaSpace.sm + 2.dp))

            Row(verticalAlignment = Alignment.CenterVertically) {
                val badgeText = when {
                    species.protectionLevel.contains("一级") -> "国家一级重点保护"
                    species.protectionLevel.contains("二级") -> "国家二级重点保护"
                    species.protectionLevel.contains("三有") -> "国家三有保护"
                    else -> "常见鸟类"
                }
                PicaBadge(
                    text = badgeText,
                    color = picaProtectionColor(species.protectionLevel),
                    style = if (species.protectionLevel == "常见") PicaBadgeStyle.Outline else PicaBadgeStyle.Soft
                )
                Spacer(Modifier.width(PicaSpace.md))
                Text(
                    text = "拼音 ${species.pinyinAbbr} / ${species.pinyin}",
                    style = PicaType.Meta,
                    color = scheme.outline,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.weight(1f)
                )
            }

            if (profileState.errorMessage != null && !profileState.hasContent) {
                Spacer(Modifier.height(PicaSpace.md))
                SpeciesProfileErrorRow(onRetry = onRetryProfile)
            }

            // 配图画廊
            SpeciesGallerySection(
                entry = profileState.entry,
                detail = profileState.detail
            )

            Spacer(modifier = Modifier.height(PicaSpace.md))
            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
            Spacer(modifier = Modifier.height(PicaSpace.md))

            // 分类阶元四宫格
            PicaPanel(
                containerColor = scheme.surfaceContainerLow,
                modifier = Modifier.fillMaxWidth()
            ) {
                Column(modifier = Modifier.padding(PicaSpace.md)) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        TaxonomyItem("目", species.orderName, Modifier.weight(1f))
                        TaxonomyDivider()
                        TaxonomyItem("科", species.familyName, Modifier.weight(1f))
                    }
                    Spacer(Modifier.height(PicaSpace.sm + 2.dp))
                    Box(
                        Modifier
                            .fillMaxWidth()
                            .height(PicaStroke.Hairline)
                            .background(scheme.outlineVariant)
                    )
                    Spacer(Modifier.height(PicaSpace.sm + 2.dp))
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        TaxonomyItem("属", species.genusName, Modifier.weight(1f))
                        TaxonomyDivider()
                        TaxonomyItem("IUCN", species.iucnStatus, Modifier.weight(1f))
                    }
                }
            }

            Spacer(modifier = Modifier.height(PicaSpace.lg))

            // 月度记录气候图
            if (monthlyHeat.isNotEmpty()) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        imageVector = Icons.Default.CalendarMonth,
                        contentDescription = null,
                        tint = scheme.primary,
                        modifier = Modifier.size(18.dp)
                    )
                    Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                    Text(
                        text = "月度记录气候图",
                        style = MaterialTheme.typography.titleSmall,
                        fontWeight = FontWeight.SemiBold,
                        color = scheme.onSurface
                    )
                }
                Spacer(Modifier.height(PicaSpace.sm))
                PicaMonthHeat(
                    months = monthlyHeat,
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(PicaSpace.xs + 2.dp))
                Text(
                    text = monthlySummary,
                    style = PicaType.TabularMeta,
                    color = scheme.outline
                )
                Spacer(modifier = Modifier.height(PicaSpace.lg))
            }

            // 居留与生境特征
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    imageVector = Icons.Default.Nature,
                    contentDescription = null,
                    tint = scheme.primary,
                    modifier = Modifier.size(18.dp)
                )
                Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                Text(
                    text = "居留与生境特征",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
            }
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
            Text(
                text = species.habit,
                style = MaterialTheme.typography.bodyMedium,
                color = scheme.onSurfaceVariant
            )

            Spacer(modifier = Modifier.height(PicaSpace.lg))

            if (remoteSounds.isNotEmpty()) {
                SpeciesSoundSection(species = species, sounds = remoteSounds)
            } else {
                BirdCallSection(species = species)
            }

            Spacer(modifier = Modifier.height(PicaSpace.lg))

            // 形态鉴别与名录描述
            Row(verticalAlignment = Alignment.CenterVertically) {
                Icon(
                    imageVector = Icons.Default.Info,
                    contentDescription = null,
                    tint = scheme.secondary,
                    modifier = Modifier.size(18.dp)
                )
                Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
                Text(
                    text = "形态鉴别与名录描述",
                    style = MaterialTheme.typography.titleSmall,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface
                )
            }
            Spacer(modifier = Modifier.height(PicaSpace.xs + 2.dp))
            Text(
                text = species.description,
                style = MaterialTheme.typography.bodyMedium,
                color = scheme.onSurfaceVariant
            )

            SpeciesProfileSections(
                entry = profileState.entry,
                detail = profileState.detail
            )

            if (profileState.checklists.isNotEmpty()) {
                Spacer(modifier = Modifier.height(PicaSpace.lg))
                SpeciesChecklistsSection(checklists = profileState.checklists)
            }

            profileState.detail?.let { detail ->
                SpeciesRecentSection(detail = detail)
            }

            Spacer(modifier = Modifier.height(PicaSpace.xl))

            PicaButton(
                text = "现场记录此鸟种目击",
                onClick = { onRecordObservation(species) },
                variant = PicaButtonVariant.Ink,
                icon = Icons.Default.Add,
                height = 44.dp,
                modifier = Modifier.fillMaxWidth()
            )
        }
    }
}

@Composable
private fun TaxonomyItem(label: String, value: String, modifier: Modifier = Modifier) {
    val scheme = MaterialTheme.colorScheme
    Column(modifier.padding(horizontal = PicaSpace.xs)) {
        Text(
            text = label,
            style = PicaType.Meta,
            color = scheme.outline,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
        Spacer(Modifier.height(PicaSpace.xxs))
        Text(
            text = value,
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface,
            maxLines = 1,
            overflow = TextOverflow.Ellipsis
        )
    }
}

@Composable
private fun SpeciesChecklistsSection(checklists: List<PlumeSpeciesChecklistName>) {
    val scheme = MaterialTheme.colorScheme
    Row(verticalAlignment = Alignment.CenterVertically) {
        Icon(
            imageVector = Icons.Default.AutoStories,
            contentDescription = null,
            tint = scheme.primary,
            modifier = Modifier.size(18.dp)
        )
        Spacer(modifier = Modifier.width(PicaSpace.xs + 2.dp))
        Text(
            text = "各名录名字",
            style = MaterialTheme.typography.titleSmall,
            fontWeight = FontWeight.SemiBold,
            color = scheme.onSurface
        )
    }
    Spacer(Modifier.height(PicaSpace.sm))
    PicaPanel(
        containerColor = scheme.surfaceContainerLow,
        modifier = Modifier.fillMaxWidth()
    ) {
        Column(modifier = Modifier.padding(horizontal = PicaSpace.md, vertical = PicaSpace.xs)) {
            checklists.forEachIndexed { index, item ->
                if (index > 0) {
                    HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                }
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(vertical = PicaSpace.sm)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Text(
                            text = checklistDisplayName(item.checklist),
                            style = PicaType.Meta,
                            fontWeight = FontWeight.SemiBold,
                            color = scheme.primary
                        )
                        if (item.version.isNotBlank()) {
                            Spacer(Modifier.width(PicaSpace.sm))
                            Text(
                                text = item.version,
                                style = PicaType.TabularMeta,
                                color = scheme.outline
                            )
                        }
                        if (!item.code.isNullOrBlank()) {
                            Spacer(Modifier.weight(1f))
                            Text(
                                text = item.code,
                                style = PicaType.TabularMeta,
                                color = scheme.outline
                            )
                        }
                    }
                    if (!item.zhName.isNullOrBlank()) {
                        Spacer(Modifier.height(PicaSpace.xxs))
                        Text(
                            text = item.zhName,
                            style = MaterialTheme.typography.bodyMedium,
                            fontWeight = FontWeight.Medium,
                            color = scheme.onSurface
                        )
                    }
                    val latinAndEn = listOfNotNull(
                        item.sciName.takeIf { it.isNotBlank() },
                        item.enName?.takeIf { it.isNotBlank() }
                    ).joinToString("  ")
                    if (latinAndEn.isNotBlank()) {
                        Spacer(Modifier.height(PicaSpace.xxs))
                        Text(
                            text = latinAndEn,
                            style = PicaType.Meta,
                            fontStyle = FontStyle.Italic,
                            color = scheme.onSurfaceVariant
                        )
                    }
                }
            }
        }
    }
}

private fun checklistDisplayName(checklist: String): String = when (checklist.lowercase()) {
    "zheng4" -> "郑光美四版"
    "avilist" -> "AviList"
    "ebird", "clements" -> "eBird / Clements"
    "ioc" -> "IOC"
    else -> checklist.uppercase()
}

@Composable
private fun TaxonomyDivider() {
    Box(
        Modifier
            .width(PicaStroke.Hairline)
            .height(28.dp)
            .background(MaterialTheme.colorScheme.outlineVariant)
    )
}
