package cn.cyber_nest.pica

import android.Manifest
import android.content.Intent
import android.content.pm.PackageManager
import android.graphics.Color as AndroidColor
import android.os.Build
import android.os.Bundle
import android.widget.Toast
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import cn.cyber_nest.pica.core.player.BirdSongPlayer
import cn.cyber_nest.pica.core.shortcut.DesktopShortcutHelper
import cn.cyber_nest.pica.core.ui.navigation.PicaDestination
import cn.cyber_nest.pica.core.voice.VoiceAsrSelfTest
import cn.cyber_nest.pica.feature.birdsong.BirdSongMiniPlayer
import cn.cyber_nest.pica.feature.birdsong.BirdSongPlaylistSheet
import cn.cyber_nest.pica.feature.lifelist.LifeListScreen
import cn.cyber_nest.pica.feature.observations.ObservationsScreen
import cn.cyber_nest.pica.feature.record.RecordScreen
import cn.cyber_nest.pica.feature.record.RecordViewModel
import cn.cyber_nest.pica.feature.settings.SettingsScreen
import cn.cyber_nest.pica.feature.species.SpeciesCatalogScreen
import cn.cyber_nest.pica.feature.species.SpeciesViewModel
import cn.cyber_nest.pica.ui.component.PicaConfirmDialog
import cn.cyber_nest.pica.ui.theme.PicaShapeCorner4
import cn.cyber_nest.pica.ui.theme.PicaStroke
import cn.cyber_nest.pica.ui.theme.PicaTheme
import cn.cyber_nest.pica.ui.theme.ThemePreferences
import cn.cyber_nest.pica.ui.theme.isPicaDarkTheme
import org.koin.androidx.compose.koinViewModel
import org.koin.compose.koinInject

class MainActivity : ComponentActivity() {

    private val triggerVoiceRecordState = mutableStateOf(false)

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        // 注册/更新动态桌面快捷菜单
        DesktopShortcutHelper.setupDynamicShortcut(this)

        checkVoiceIntent(intent)
        checkDebugAsrIntent(intent)

        setContent {
            val themePreferences: ThemePreferences = koinInject()
            val themeConfig by themePreferences.config.collectAsStateWithLifecycle()
            val darkTheme = isPicaDarkTheme(themeConfig)

            LaunchedEffect(darkTheme) {
                val barStyle = if (darkTheme) {
                    SystemBarStyle.dark(AndroidColor.TRANSPARENT)
                } else {
                    SystemBarStyle.light(AndroidColor.TRANSPARENT, AndroidColor.TRANSPARENT)
                }
                enableEdgeToEdge(statusBarStyle = barStyle, navigationBarStyle = barStyle)
            }

            PicaTheme(config = themeConfig) {
                PicaApp(
                    triggerVoiceRecord = triggerVoiceRecordState.value,
                    onVoiceRecordConsumed = { triggerVoiceRecordState.value = false }
                )
            }
        }
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        checkVoiceIntent(intent)
        checkDebugAsrIntent(intent)
    }

    /** DEBUG 构建下的端侧识别自检入口，release 包直接忽略 */
    private fun checkDebugAsrIntent(intent: Intent?) {
        if (!BuildConfig.DEBUG || intent == null) return
        when (intent.action) {
            VoiceAsrSelfTest.ACTION_RUN -> VoiceAsrSelfTest.run(
                this,
                intent.getStringExtra(VoiceAsrSelfTest.EXTRA_WAV),
                null,
            )

            VoiceAsrSelfTest.ACTION_TTS_RUN -> VoiceAsrSelfTest.run(
                this,
                null,
                intent.getStringExtra(VoiceAsrSelfTest.EXTRA_TEXT),
            )
        }
    }

    private fun checkVoiceIntent(intent: Intent?) {
        if (intent != null) {
            val isAction = intent.action == DesktopShortcutHelper.ACTION_VOICE_RECORD
            val isExtra = intent.getBooleanExtra(DesktopShortcutHelper.EXTRA_START_VOICE_RECORD, false)
            if (isAction || isExtra) {
                triggerVoiceRecordState.value = true
            }
        }
    }
}

@Composable
fun PicaApp(
    triggerVoiceRecord: Boolean = false,
    onVoiceRecordConsumed: () -> Unit = {}
) {
    var currentDestination by rememberSaveable { mutableStateOf(PicaDestination.RECORD) }
    var showSettings by rememberSaveable { mutableStateOf(false) }
    val tabStateHolder = rememberSaveableStateHolder()

    LaunchedEffect(triggerVoiceRecord) {
        if (triggerVoiceRecord) {
            showSettings = false
            currentDestination = PicaDestination.RECORD
        }
    }

    val speciesViewModel: SpeciesViewModel = koinViewModel()
    val recordViewModel: RecordViewModel = koinViewModel()

    val allSpecies by speciesViewModel.speciesList.collectAsStateWithLifecycle()

    val context = LocalContext.current
    val birdSongPlayer: BirdSongPlayer = koinInject()
    val birdSongState by birdSongPlayer.state.collectAsStateWithLifecycle()
    var showPlaylist by remember { mutableStateOf(false) }
    var showClearPlaylistConfirm by remember { mutableStateOf(false) }

    val notificationPermission = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission()
    ) { }

    val ensureNotificationPermission: () -> Unit = {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            notificationPermission.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
    }
    val onPlayToggle: () -> Unit = {
        ensureNotificationPermission()
        birdSongPlayer.toggle()
    }

    LaunchedEffect(birdSongState.message) {
        birdSongState.message?.let { text ->
            Toast.makeText(context, text, Toast.LENGTH_SHORT).show()
            birdSongPlayer.consumeMessage()
        }
    }

    if (showSettings) {
        SettingsScreen(onBack = { showSettings = false })
    } else {
        Scaffold(
            containerColor = MaterialTheme.colorScheme.background,
            bottomBar = {
                Column {
                    if (birdSongState.entries.isNotEmpty()) {
                        BirdSongMiniPlayer(
                            state = birdSongState,
                            onOpen = { showPlaylist = true },
                            onToggle = onPlayToggle,
                            onNext = { birdSongPlayer.next() },
                            onPrevious = { birdSongPlayer.previous() },
                            onSkipIntro = { birdSongPlayer.skipIntro() }
                        )
                    }
                    PicaBottomBar(
                        currentDestination = currentDestination,
                        onDestinationSelected = { currentDestination = it }
                    )
                }
            },
            modifier = Modifier.fillMaxSize()
        ) { innerPadding ->
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .padding(innerPadding)
            ) {
                tabStateHolder.SaveableStateProvider(currentDestination) {
                    when (currentDestination) {
                        PicaDestination.RECORD -> {
                            RecordScreen(
                                recordViewModel = recordViewModel,
                                speciesList = allSpecies,
                                triggerVoiceRecord = triggerVoiceRecord,
                                onVoiceRecordConsumed = onVoiceRecordConsumed
                            )
                        }

                        PicaDestination.OBSERVATIONS -> {
                            ObservationsScreen(
                                allSpecies = allSpecies,
                                onOpenSpeciesDetail = { localSpecies ->
                                    speciesViewModel.onSelectSpecies(localSpecies)
                                    currentDestination = PicaDestination.SPECIES
                                },
                                onRecordObservation = { speciesId, speciesName, locationName ->
                                    recordViewModel.addQuickObservation(
                                        speciesId = speciesId,
                                        count = 1,
                                        locationName = locationName,
                                        photoUris = emptyList(),
                                        notes = "来自鸟讯 $speciesName"
                                    )
                                    currentDestination = PicaDestination.RECORD
                                }
                            )
                        }

                        PicaDestination.SPECIES -> {
                            SpeciesCatalogScreen(
                                speciesViewModel = speciesViewModel,
                                onRecordSpecies = { species ->
                                    recordViewModel.addQuickObservation(
                                        speciesId = species.id,
                                        count = 1,
                                        locationName = null,
                                        photoUris = emptyList(),
                                        notes = "从图鉴快速添加"
                                    )
                                    currentDestination = PicaDestination.RECORD
                                }
                            )
                        }

                        PicaDestination.LIFE_LIST -> {
                            LifeListScreen(onOpenSettings = { showSettings = true })
                        }
                    }
                }
            }
        }
    }

    if (showPlaylist) {
        BirdSongPlaylistSheet(
            state = birdSongState,
            onDismiss = { showPlaylist = false },
            onPlayFrom = { speciesId ->
                ensureNotificationPermission()
                birdSongPlayer.playFrom(speciesId)
            },
            onRemove = { speciesId -> birdSongPlayer.remove(speciesId) },
            onClear = { showClearPlaylistConfirm = true },
            onToggleShuffle = { birdSongPlayer.toggleShuffle() },
            onToggle = onPlayToggle,
            onNext = { birdSongPlayer.next() },
            onPrevious = { birdSongPlayer.previous() }
        )
    }

    if (showClearPlaylistConfirm) {
        PicaConfirmDialog(
            title = "清空听鸟鸣列表？",
            message = "列表里的 ${birdSongState.entries.size} 种鸟会被移除，当前播放也会停止；之后可以重新从图鉴添加。",
            confirmText = "清空",
            destructive = false,
            onDismiss = { showClearPlaylistConfirm = false },
            onConfirm = {
                birdSongPlayer.clear()
                showClearPlaylistConfirm = false
            }
        )
    }
}

/**
 * 极简底部导航栏：纯平表面 + 顶部 0.5dp 发丝分割线 + 4dp 轻底指示器。
 */
@Composable
private fun PicaBottomBar(
    currentDestination: PicaDestination,
    onDestinationSelected: (PicaDestination) -> Unit
) {
    val scheme = MaterialTheme.colorScheme
    Surface(
        color = scheme.surface,
        tonalElevation = 0.dp,
        shadowElevation = 0.dp,
        modifier = Modifier.fillMaxWidth()
    ) {
        Column {
            Box(
                Modifier
                    .fillMaxWidth()
                    .height(PicaStroke.Hairline)
                    .background(scheme.outlineVariant)
            )

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    // 先让出系统导航栏内边距，再固定键位高度，防止标签被裁剪
                    .navigationBarsPadding()
                    .height(60.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                PicaDestination.entries.forEach { destination ->
                    val isSelected = currentDestination == destination
                    Box(
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight()
                            .clickable { onDestinationSelected(destination) },
                        contentAlignment = Alignment.Center
                    ) {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.Center
                        ) {
                            Box(
                                modifier = Modifier
                                    .width(48.dp)
                                    .height(28.dp)
                                    .background(
                                        color = if (isSelected) scheme.primaryContainer else Color.Transparent,
                                        shape = PicaShapeCorner4
                                    ),
                                contentAlignment = Alignment.Center
                            ) {
                                Icon(
                                    imageVector = if (isSelected) destination.selectedIcon else destination.unselectedIcon,
                                    contentDescription = destination.title,
                                    tint = if (isSelected) scheme.primary else scheme.onSurfaceVariant,
                                    modifier = Modifier.size(20.dp)
                                )
                            }
                            Spacer(Modifier.height(3.dp))
                            Text(
                                text = destination.title,
                                style = MaterialTheme.typography.labelSmall,
                                fontWeight = if (isSelected) FontWeight.SemiBold else FontWeight.Normal,
                                color = if (isSelected) scheme.primary else scheme.onSurfaceVariant
                            )
                        }
                    }
                }
            }
        }
    }
}
