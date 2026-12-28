package cn.cyber_nest.pica.feature.species.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.text.style.TextDecoration
import cn.cyber_nest.pica.core.plume.model.PlumeSpeciesIntro
import cn.cyber_nest.pica.ui.component.PicaFormSectionHeader
import cn.cyber_nest.pica.ui.theme.PicaSpace
import cn.cyber_nest.pica.ui.theme.PicaType

/**
 * 简介（中文维基百科首段，CC BY-SA 4.0）。
 *
 * license / url / attribution 是强制署名项：正文下面必须紧贴一行可点击的
 * 「{attribution} · {license}」，链到接口给的 oldid 固定版本。这里全部用接口值，
 * 不硬编码许可文案。
 */
@Composable
internal fun SpeciesIntroSection(
    intro: PlumeSpeciesIntro,
    modifier: Modifier = Modifier
) {
    val text = intro.text.trim()
    if (text.isEmpty()) return

    val scheme = MaterialTheme.colorScheme
    val uriHandler = LocalUriHandler.current
    val url = intro.url?.trim()?.takeIf { it.isNotEmpty() }
    val attribution = intro.attribution?.trim()?.takeIf { it.isNotEmpty() }
    val license = intro.license?.trim()?.takeIf { it.isNotEmpty() }
    val credits = listOfNotNull(attribution, license)
    val creditLabel = when {
        credits.isNotEmpty() -> credits.joinToString(" / ") + if (url != null) " ↗" else ""
        url != null -> "查看原始条目 ↗"
        else -> null
    }

    Column(modifier = modifier.fillMaxWidth()) {
        PicaFormSectionHeader(title = "简介")
        Spacer(Modifier.height(PicaSpace.sm))
        Text(
            text = text,
            style = MaterialTheme.typography.bodyMedium,
            color = scheme.onSurfaceVariant
        )
        if (creditLabel != null) {
            Spacer(Modifier.height(PicaSpace.sm))
            Text(
                text = creditLabel,
                style = PicaType.Micro,
                color = scheme.primary,
                textDecoration = if (url != null) TextDecoration.Underline else null,
                modifier = if (url != null) {
                    Modifier.clickable { runCatching { uriHandler.openUri(url) } }
                } else {
                    Modifier
                }
            )
        }
    }
}
