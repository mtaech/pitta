package cn.cyber_nest.pica.feature.observations.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import cn.cyber_nest.pica.core.region.RegionLibrary
import cn.cyber_nest.pica.ui.component.PicaSheetDragHandle
import cn.cyber_nest.pica.ui.theme.PicaSheetShape
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaStroke

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun RegionPickerSheet(
    currentProvinceCode: String,
    currentCityCode: String,
    onSelectRegion: (provinceCode: String, provinceName: String, cityCode: String, cityName: String) -> Unit,
    onDismiss: () -> Unit
) {
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scheme = MaterialTheme.colorScheme
    val context = LocalContext.current
    val provinces = remember(context) {
        RegionLibrary.ensureLoaded(context)
        RegionLibrary.provinces()
    }

    var activeProvince by remember {
        mutableStateOf(
            provinces.find { it.code == currentProvinceCode } ?: provinces.firstOrNull()
        )
    }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = scheme.surface,
        shape = PicaSheetShape,
        dragHandle = { PicaSheetDragHandle() }
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .height(480.dp)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(horizontal = PicaSpace.lg, vertical = PicaSpace.xs),
                verticalAlignment = Alignment.CenterVertically
            ) {
                Text(
                    text = "选择鸟讯地区",
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                    color = scheme.onSurface,
                    modifier = Modifier.weight(1f)
                )
                IconButton(onClick = onDismiss, modifier = Modifier.size(32.dp)) {
                    Icon(
                        imageVector = Icons.Default.Close,
                        contentDescription = "关闭",
                        tint = scheme.onSurfaceVariant,
                        modifier = Modifier.size(18.dp)
                    )
                }
            }

            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .weight(1f)
            ) {
                LazyColumn(
                    modifier = Modifier
                        .weight(0.42f)
                        .fillMaxHeight()
                        .background(scheme.surfaceContainerLow)
                ) {
                    item {
                        val isNationSelected = currentProvinceCode.isBlank()
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable {
                                    onSelectRegion("", "", "", "")
                                    onDismiss()
                                }
                                .background(if (isNationSelected) scheme.surface else scheme.surfaceContainerLow)
                                .padding(horizontal = PicaSpace.lg, vertical = 14.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = "全国",
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = if (isNationSelected) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (isNationSelected) scheme.primary else scheme.onSurface,
                                modifier = Modifier.weight(1f)
                            )
                            if (isNationSelected) {
                                Icon(
                                    imageVector = Icons.Default.Check,
                                    contentDescription = null,
                                    tint = scheme.primary,
                                    modifier = Modifier.size(16.dp)
                                )
                            }
                        }
                        HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                    }

                    items(provinces) { province ->
                        val isProvinceActive = activeProvince?.code == province.code
                        val isCurrentSelectedProvince = currentProvinceCode == province.code
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clickable { activeProvince = province }
                                .background(if (isProvinceActive) scheme.surface else scheme.surfaceContainerLow)
                                .padding(horizontal = PicaSpace.lg, vertical = 14.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = province.name,
                                style = MaterialTheme.typography.bodyMedium,
                                fontWeight = if (isProvinceActive || isCurrentSelectedProvince) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (isCurrentSelectedProvince) scheme.primary else scheme.onSurface,
                                modifier = Modifier.weight(1f)
                            )
                        }
                    }
                }

                LazyColumn(
                    modifier = Modifier
                        .weight(0.58f)
                        .fillMaxHeight()
                        .background(scheme.surface)
                ) {
                    activeProvince?.let { province ->
                        item {
                            val isAllProvinceSelected = currentProvinceCode == province.code && currentCityCode.isBlank()
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clickable {
                                        onSelectRegion(province.code, province.name, "", "")
                                        onDismiss()
                                    }
                                    .padding(horizontal = PicaSpace.lg, vertical = 14.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                Text(
                                    text = "全${province.name}",
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (isAllProvinceSelected) FontWeight.SemiBold else FontWeight.Normal,
                                    color = if (isAllProvinceSelected) scheme.primary else scheme.onSurface,
                                    modifier = Modifier.weight(1f)
                                )
                                if (isAllProvinceSelected) {
                                    Icon(
                                        imageVector = Icons.Default.Check,
                                        contentDescription = null,
                                        tint = scheme.primary,
                                        modifier = Modifier.size(16.dp)
                                    )
                                }
                            }
                            HorizontalDivider(thickness = PicaStroke.Hairline, color = scheme.outlineVariant)
                        }

                        items(province.children) { city ->
                            val isCitySelected = currentProvinceCode == province.code && currentCityCode == city.code
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clickable {
                                        onSelectRegion(province.code, province.name, city.code, city.name)
                                        onDismiss()
                                    }
                                    .padding(horizontal = PicaSpace.lg, vertical = 14.dp),
                                verticalAlignment = Alignment.CenterVertically
                            ) {
                                Text(
                                    text = city.name,
                                    style = MaterialTheme.typography.bodyMedium,
                                    fontWeight = if (isCitySelected) FontWeight.SemiBold else FontWeight.Normal,
                                    color = if (isCitySelected) scheme.primary else scheme.onSurface,
                                    modifier = Modifier.weight(1f)
                                )
                                if (isCitySelected) {
                                    Icon(
                                        imageVector = Icons.Default.Check,
                                        contentDescription = null,
                                        tint = scheme.primary,
                                        modifier = Modifier.size(16.dp)
                                    )
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
