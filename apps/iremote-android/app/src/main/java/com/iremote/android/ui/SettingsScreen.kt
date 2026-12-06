package com.iremote.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Visibility
import androidx.compose.material.icons.rounded.VisibilityOff
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import com.iremote.android.data.AppRepository
import com.iremote.android.data.ClientPrefs
import kotlin.math.roundToInt

private val BITRATE_STOPS = intArrayOf(5, 15, 30, 50, 80)

private fun mbpsToSliderPos(mbps: Int): Float {
    val clamped = mbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS)
    val segCount = BITRATE_STOPS.size - 1
    for (i in 0 until segCount) {
        val lo = BITRATE_STOPS[i]
        val hi = BITRATE_STOPS[i + 1]
        if (clamped <= hi) {
            val frac = (clamped - lo).toFloat() / (hi - lo).toFloat()
            return ((i + frac) / segCount) * 100f
        }
    }
    return 100f
}

private fun sliderPosToMbps(pos: Float): Int {
    val clamped = pos.coerceIn(0f, 100f)
    val segCount = BITRATE_STOPS.size - 1
    val scaled = (clamped / 100f) * segCount
    val idx = scaled.toInt().coerceIn(0, segCount - 1)
    val frac = scaled - idx
    val lo = BITRATE_STOPS[idx]
    val hi = BITRATE_STOPS[idx + 1]
    return (lo + frac * (hi - lo)).roundToInt()
}

/**
 * 100% PC-Style Settings trimmed strictly to working Android features.
 */
@Composable
fun SettingsScreen(
    prefs: ClientPrefs,
    isWideLayout: Boolean,
    onUpdatePrefs: (ClientPrefs) -> Unit,
    onNotify: (String, Boolean) -> Unit,
    onResetDefault: () -> Unit,
    onSaveAndApply: (ClientPrefs) -> Unit
) {
    val p = LocalIRemotePalette.current
    val lang = prefs.language
    val scrollState = rememberScrollState()
    var primaryUrlDraft by remember { mutableStateOf(prefs.relayServerUrl) }
    LaunchedEffect(prefs.relayServerUrl) {
        primaryUrlDraft = prefs.relayServerUrl
    }

    val decoderOptions = remember(lang) {
        listOf(
            "auto" to Strings.tr(lang, "decAuto"),
            "hardware" to Strings.tr(lang, "decHw"),
            "software" to Strings.tr(lang, "decSw")
        )
    }
    val codecOptions = remember(lang) {
        listOf(
            "auto" to Strings.tr(lang, "decAuto"),
            "H.264" to "H.264",
            "HEVC" to "HEVC",
            "AV1" to "AV1"
        )
    }
    val audioOptions = remember {
        listOf(
            "stereo" to "Stereo",
            "5.1" to "5.1 Surround",
            "7.1" to "7.1 Surround"
        )
    }
    val rotationOptions = remember(lang) {
        listOf(
            "auto" to Strings.tr(lang, "rotAuto"),
            "landscape" to Strings.tr(lang, "rotLandscape"),
            "portrait" to Strings.tr(lang, "rotPortrait")
        )
    }
    val gameModeOn = prefs.gameMode
    val effectiveAllowGamepad = gameModeOn || prefs.allowGamepad

    Column(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(scrollState)
            .padding(
                horizontal = if (isWideLayout) 28.dp else 16.dp,
                vertical = 8.dp
            ),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Column(
            modifier = Modifier
                .widthIn(max = 760.dp)
                .fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(18.dp)
        ) {
            // ==================== GROUP 1: VIDEO & AUDIO ====================
            SettingsGroup(title = Strings.tr(lang, "secVideoAudio")) {
                // Mobile Bitrate non-linear slider: 5 / 15 / 30 / 50 / 80 Mbps
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 18.dp, vertical = 14.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            text = "Bitrate",
                            color = p.textPrimary,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Bold
                        )
                        Text(
                            text = "${prefs.bitrateMbps} Mbps",
                            color = p.primary,
                            fontSize = 14.5.sp,
                            fontWeight = FontWeight.Bold,
                            fontFamily = FontFamily.Monospace
                        )
                    }
                    IRemoteBitrateSlider(
                        progress = mbpsToSliderPos(prefs.bitrateMbps) / 100f,
                        onProgressChange = { frac ->
                            onUpdatePrefs(prefs.copy(bitrateMbps = sliderPosToMbps(frac * 100f)))
                        }
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        listOf("5", "15", "30", "50", "80").forEach { stop ->
                            Text(
                                text = "$stop Mbps",
                                color = p.textMuted,
                                fontSize = 11.sp,
                                fontWeight = FontWeight.SemiBold,
                                fontFamily = FontFamily.Monospace
                            )
                        }
                    }
                }

                HairlineDivider()
                SettingsSelectRow(
                    label = Strings.tr(lang, "decoder"),
                    selectedLabel = decoderOptions.firstOrNull { it.first == prefs.videoDecoder }?.second
                        ?: Strings.tr(lang, "decAuto"),
                    options = decoderOptions,
                    onSelect = { onUpdatePrefs(prefs.copy(videoDecoder = it)) }
                )

                HairlineDivider()
                SettingsSelectRow(
                    label = "Codec",
                    selectedLabel = codecOptions.firstOrNull { it.first == prefs.videoCodec }?.second
                        ?: Strings.tr(lang, "decAuto"),
                    options = codecOptions,
                    onSelect = { onUpdatePrefs(prefs.copy(videoCodec = it)) }
                )

                HairlineDivider()
                SettingsSelectRow(
                    label = Strings.tr(lang, "audioMode"),
                    selectedLabel = audioOptions.firstOrNull { it.first == prefs.audioConfig }?.second
                        ?: "Stereo",
                    options = audioOptions,
                    onSelect = { onUpdatePrefs(prefs.copy(audioConfig = it)) }
                )

                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "enableAudio"),
                    checked = prefs.enableAudio,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(enableAudio = it)) }
                )

                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "framePacing"),
                    checked = if (gameModeOn) false else prefs.framePacing,
                    enabled = !gameModeOn,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(framePacing = it)) }
                )
            }

            // ==================== GROUP 2: TOUCH, MOUSE & KEYBOARD ====================
            SettingsGroup(title = Strings.tr(lang, "secMouseKb")) {
                SettingsToggleRow(
                    label = Strings.tr(lang, "absMouse"),
                    checked = if (gameModeOn) false else prefs.absoluteMouse,
                    enabled = !gameModeOn,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(absoluteMouse = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "touchTrackpad"),
                    checked = prefs.touchTrackpad,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(touchTrackpad = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "swapMouse"),
                    checked = prefs.swapMouseButtons,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(swapMouseButtons = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "revScroll"),
                    checked = if (gameModeOn) false else prefs.reverseScroll,
                    enabled = !gameModeOn,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(reverseScroll = it)) }
                )
            }

            // ==================== GROUP 3: GAMEPAD ====================
            SettingsGroup(title = Strings.tr(lang, "secGamepad")) {
                SettingsToggleRow(
                    label = Strings.tr(lang, "clientGamepad"),
                    checked = effectiveAllowGamepad,
                    enabled = !gameModeOn,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(allowGamepad = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "swapFace"),
                    checked = prefs.swapFaceButtons,
                    enabled = effectiveAllowGamepad,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(swapFaceButtons = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "forcePad1"),
                    checked = prefs.forceGamepadOne,
                    enabled = effectiveAllowGamepad,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(forceGamepadOne = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "padMouse"),
                    checked = prefs.gamepadMouse,
                    enabled = effectiveAllowGamepad,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(gamepadMouse = it)) }
                )
            }

            // ==================== GROUP 4: INTERFACE & SYSTEM ====================
            SettingsGroup(title = Strings.tr(lang, "secUiSystem")) {
                SettingsSelectRow(
                    label = Strings.tr(lang, "screenRotation"),
                    selectedLabel = rotationOptions.firstOrNull { it.first == prefs.screenRotation }?.second
                        ?: Strings.tr(lang, "rotAuto"),
                    options = rotationOptions,
                    onSelect = { onUpdatePrefs(prefs.copy(screenRotation = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "keepAwake"),
                    checked = prefs.keepAwake,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(keepAwake = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "connWarn"),
                    checked = prefs.showConnectionQuality,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(showConnectionQuality = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "clipboardSyncLabel"),
                    checked = prefs.clipboardSync,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(clipboardSync = it)) }
                )
                HairlineDivider()
                SettingsToggleRow(
                    label = Strings.tr(lang, "discoverLocalLabel"),
                    subtitle = Strings.tr(lang, "discoverLocalNote"),
                    checked = prefs.discoverLocalDevices,
                    onCheckedChange = { onUpdatePrefs(prefs.copy(discoverLocalDevices = it)) }
                )
            }

            // ==================== GROUP 5: RELAY SERVER (MANUAL + BACKUP SUBMENU) ====================
            RelayServerCard(
                lang = lang,
                enabled = prefs.relayEnabled,
                serverUrl = prefs.relayServerUrl,
                urlInput = primaryUrlDraft,
                onUrlInputChange = { primaryUrlDraft = it },
                backupServers = prefs.relayBackupServers,
                onToggleEnabled = { next ->
                    onUpdatePrefs(prefs.copy(relayEnabled = next))
                },
                onSavePrimary = { url ->
                    primaryUrlDraft = url
                    val dedupedBackups = prefs.relayBackupServers.filterNot {
                        it.trim().trimEnd('/').equals(url, ignoreCase = true)
                    }
                    onUpdatePrefs(
                        prefs.copy(
                            relayServerUrl = url,
                            relayBackupServers = dedupedBackups
                        )
                    )
                    onNotify(Strings.tr(lang, "saved"), false)
                },
                onChangeBackups = { nextBackups ->
                    onUpdatePrefs(prefs.copy(relayBackupServers = nextBackups))
                },
                onNotify = onNotify
            )

            // Bottom Actions
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp, bottom = 20.dp),
                horizontalArrangement = Arrangement.End,
                verticalAlignment = Alignment.CenterVertically
            ) {
                UtilButton(
                    onClick = onResetDefault,
                    modifier = Modifier.height(40.dp)
                ) {
                    Text(
                        text = Strings.tr(lang, "resetDef"),
                        color = p.utilBtnText,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.padding(horizontal = 18.dp)
                    )
                }
                Spacer(Modifier.width(10.dp))
                PrimaryButton(
                    text = Strings.tr(lang, "saveApply"),
                    height = 40.dp,
                    fontSize = 13,
                    onClick = {
                        val trimmedDraft = primaryUrlDraft.trim()
                        val finalPrefs = if (prefs.relayEnabled) {
                            if (trimmedDraft.isEmpty()) {
                                if (prefs.relayServerUrl.isNotEmpty()) {
                                    primaryUrlDraft = ""
                                    prefs.copy(relayServerUrl = "")
                                } else {
                                    prefs
                                }
                            } else {
                                val normalized = normalizeHttpServerUrl(trimmedDraft)
                                if (normalized == null) {
                                    onNotify(Strings.tr(lang, "invalidServerUrl"), true)
                                    return@PrimaryButton
                                }
                                primaryUrlDraft = normalized
                                val dedupedBackups = prefs.relayBackupServers.filterNot {
                                    it.trim().trimEnd('/').equals(normalized, ignoreCase = true)
                                }
                                prefs.copy(
                                    relayServerUrl = normalized,
                                    relayBackupServers = dedupedBackups
                                )
                            }
                        } else {
                            prefs
                        }
                        onSaveAndApply(finalPrefs)
                    }
                )
            }
        }
    }
}

private fun isPrivateOrLocalHttpHost(host: String): Boolean {
    val h = host.trim().lowercase().removePrefix("[").removeSuffix("]")
    if (h.isEmpty()) return false
    if (h == "localhost" || h.endsWith(".local")) return true
    if (h.contains(':')) {
        return h == "::1" || h.startsWith("fc") || h.startsWith("fd") || h.startsWith("fe80")
    }
    val parts = h.split('.')
    if (parts.size == 4) {
        val nums = parts.map { it.toIntOrNull() }
        if (nums.all { it != null && it in 0..255 }) {
            val a = nums[0]!!
            val b = nums[1]!!
            return a == 127 ||
                a == 10 ||
                (a == 172 && b in 16..31) ||
                (a == 192 && b == 168) ||
                (a == 169 && b == 254) ||
                (a == 100 && b in 64..127) ||
                a == 26
        }
    }
    return false
}

private fun normalizeHttpServerUrl(raw: String): String? {
    val trimmed = raw.trim().trimEnd('/')
    if (trimmed.isEmpty() || trimmed.any { it.isWhitespace() }) return null
    return try {
        val uri = java.net.URI(trimmed)
        val scheme = uri.scheme?.lowercase() ?: return null
        if (scheme != "http" && scheme != "https") return null
        val host = uri.host?.takeIf { it.isNotBlank() } ?: return null
        if (scheme == "http" && !isPrivateOrLocalHttpHost(host)) return null
        trimmed
    } catch (_: Exception) {
        null
    }
}

private fun maskServerUrl(raw: String): String {
    val trimmed = raw.trim()
    if (trimmed.isEmpty()) return ""
    val schemeIdx = trimmed.indexOf("://")
    return if (schemeIdx >= 0) {
        val prefixLen = (schemeIdx + 6).coerceAtMost(trimmed.length)
        trimmed.substring(0, prefixLen) + "***"
    } else {
        val prefixLen = 3.coerceAtMost(trimmed.length)
        trimmed.substring(0, prefixLen) + "***"
    }
}

private class MaskedUrlVisualTransformation : VisualTransformation {
    override fun filter(text: AnnotatedString): TransformedText {
        val orig = text.text
        if (orig.isEmpty()) {
            return TransformedText(AnnotatedString(""), OffsetMapping.Identity)
        }
        val masked = maskServerUrl(orig)
        val offsetMap = object : OffsetMapping {
            override fun originalToTransformed(offset: Int): Int =
                offset.coerceIn(0, masked.length)

            override fun transformedToOriginal(offset: Int): Int =
                offset.coerceIn(0, orig.length)
        }
        return TransformedText(AnnotatedString(masked), offsetMap)
    }
}

@Composable
private fun RelayServerCard(
    lang: String,
    enabled: Boolean,
    serverUrl: String,
    urlInput: String,
    onUrlInputChange: (String) -> Unit,
    backupServers: List<String>,
    onToggleEnabled: (Boolean) -> Unit,
    onSavePrimary: (String) -> Unit,
    onChangeBackups: (List<String>) -> Unit,
    onNotify: (String, Boolean) -> Unit
) {
    val p = LocalIRemotePalette.current
    var revealPrimary by remember { mutableStateOf(false) }
    var primaryFocused by remember { mutableStateOf(false) }
    var backupOpen by remember { mutableStateOf(false) }
    var backupInput by remember { mutableStateOf("") }
    var revealedBackupIdx by remember { mutableStateOf<Int?>(null) }
    val maskedTransform = remember { MaskedUrlVisualTransformation() }
    val focusManager = LocalFocusManager.current

    LaunchedEffect(enabled) {
        if (!enabled) {
            backupOpen = false
            revealPrimary = false
            revealedBackupIdx = null
        }
    }

    val orangeBg = Color(0xFFEA580C)

    fun savePrimary() {
        val trimmed = urlInput.trim()
        if (trimmed.isEmpty()) {
            onNotify(Strings.tr(lang, "serverUrlRequired"), true)
            return
        }
        val normalized = normalizeHttpServerUrl(trimmed)
        if (normalized == null) {
            onNotify(Strings.tr(lang, "invalidServerUrl"), true)
            return
        }
        revealPrimary = false
        focusManager.clearFocus(force = true)
        onSavePrimary(normalized)
    }

    fun addBackup() {
        val trimmed = backupInput.trim()
        if (trimmed.isEmpty()) {
            onNotify(Strings.tr(lang, "serverUrlRequired"), true)
            return
        }
        val normalized = normalizeHttpServerUrl(trimmed)
        if (normalized == null) {
            onNotify(Strings.tr(lang, "invalidServerUrl"), true)
            return
        }
        val primaryNorm = serverUrl.trim().trimEnd('/')
        if (primaryNorm.isNotEmpty() && normalized.equals(primaryNorm, ignoreCase = true)) {
            onNotify(Strings.tr(lang, "backupDuplicatePrimary"), true)
            return
        }
        if (backupServers.any { it.trim().trimEnd('/').equals(normalized, ignoreCase = true) }) {
            backupInput = ""
            return
        }
        onChangeBackups(backupServers + normalized)
        backupInput = ""
        onNotify(Strings.tr(lang, "backupAdded"), false)
    }

    GlassCard(modifier = Modifier.fillMaxWidth(), cornerRadius = 16.dp) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 18.dp, vertical = 14.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Row(
                    modifier = Modifier.weight(1f),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Text(
                        text = "Relay Server",
                        color = p.textPrimary,
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.Bold
                    )
                    if (!enabled) {
                        Text(
                            text = Strings.tr(lang, "localOnlyNote"),
                            color = p.rose,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    } else if (serverUrl.isBlank()) {
                        Text(
                            text = Strings.tr(lang, "relayUrlMissingWarn"),
                            color = p.amber,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }
                }
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .height(26.dp)
                            .alpha(if (enabled) 1f else 0.42f)
                            .clip(RoundedCornerShape(8.dp))
                            .background(orangeBg)
                            .clickable(
                                enabled = enabled,
                                indication = null,
                                interactionSource = remember { MutableInteractionSource() }
                            ) { backupOpen = true }
                            .padding(horizontal = 9.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = if (backupServers.isNotEmpty()) "+ ${backupServers.size}" else "+",
                            color = Color.White,
                            fontSize = 12.sp,
                            fontWeight = FontWeight.Bold,
                            fontFamily = FontFamily.Monospace
                        )
                    }
                    IRemoteSwitch(checked = enabled, onCheckedChange = onToggleEnabled)
                }
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .alpha(if (enabled) 1f else 0.45f),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
                verticalAlignment = Alignment.CenterVertically
            ) {
                GlassInputField(
                    value = urlInput,
                    onValueChange = { if (enabled) onUrlInputChange(it) },
                    placeholder = "https://iremote.domain.com",
                    monospace = true,
                    height = 42.dp,
                    visualTransformation = if (!revealPrimary && !primaryFocused && urlInput.isNotBlank()) maskedTransform else null,
                    onFocusChange = { isFocused -> primaryFocused = isFocused },
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Uri,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done
                    ),
                    keyboardActions = KeyboardActions(onDone = { if (enabled) savePrimary() }),
                    trailing = {
                        if (urlInput.isNotBlank()) {
                            Box(
                                modifier = Modifier
                                    .size(30.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .clickable(enabled = enabled) { revealPrimary = !revealPrimary },
                                contentAlignment = Alignment.Center
                            ) {
                                Icon(
                                    imageVector = if (revealPrimary) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                                    contentDescription = Strings.tr(lang, "toggleUrlTip"),
                                    tint = p.textMuted,
                                    modifier = Modifier.size(16.dp)
                                )
                            }
                        }
                    },
                    modifier = Modifier.weight(1f)
                )
                PrimaryButton(
                    text = Strings.tr(lang, "save"),
                    enabled = enabled,
                    height = 42.dp,
                    fontSize = 13,
                    onClick = { savePrimary() },
                    modifier = Modifier.width(86.dp)
                )
            }
        }
    }

    if (backupOpen && enabled) {
        Dialog(
            onDismissRequest = {
                backupOpen = false
                revealedBackupIdx = null
            },
            properties = DialogProperties(
                usePlatformDefaultWidth = false,
                decorFitsSystemWindows = false
            )
        ) {
            val shape = RoundedCornerShape(16.dp)
            Box(
                modifier = Modifier
                    .fillMaxSize()
                    .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
                    .imePadding()
                    .padding(horizontal = 20.dp, vertical = 16.dp),
                contentAlignment = Alignment.Center
            ) {
                Box(
                    modifier = Modifier
                        .matchParentSize()
                        .clickable(
                            indication = null,
                            interactionSource = remember { MutableInteractionSource() }
                        ) {
                            backupOpen = false
                            revealedBackupIdx = null
                        }
                )
                Column(
                    modifier = Modifier
                        .widthIn(max = 480.dp)
                        .fillMaxWidth()
                        .shadow(elevation = 16.dp, shape = shape)
                        .clip(shape)
                        .background(p.popoverBg)
                        .verticalScroll(rememberScrollState())
                        .padding(18.dp),
                    verticalArrangement = Arrangement.spacedBy(12.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Text(
                            text = Strings.tr(lang, "backupServersTitle"),
                            color = p.textPrimary,
                            fontSize = 15.sp,
                            fontWeight = FontWeight.Bold
                        )
                        UtilButton(
                            onClick = {
                                backupOpen = false
                                revealedBackupIdx = null
                            },
                            modifier = Modifier.size(30.dp),
                            cornerRadius = 8.dp
                        ) {
                            Text(
                                text = "×",
                                color = p.utilBtnText,
                                fontSize = 16.sp,
                                fontWeight = FontWeight.Bold
                            )
                        }
                    }

                    if (backupServers.isEmpty()) {
                        GlassSubCard(
                            modifier = Modifier.fillMaxWidth(),
                            cornerRadius = 11.dp
                        ) {
                            Text(
                                text = Strings.tr(lang, "noBackupServers"),
                                color = p.textMuted,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Medium,
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 16.dp, horizontal = 12.dp)
                            )
                        }
                    } else {
                        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                            backupServers.forEachIndexed { idx, srv ->
                                val isShown = revealedBackupIdx == idx
                                GlassSubCard(
                                    modifier = Modifier.fillMaxWidth(),
                                    cornerRadius = 11.dp
                                ) {
                                    Row(
                                        modifier = Modifier
                                            .fillMaxWidth()
                                            .padding(horizontal = 10.dp, vertical = 8.dp),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                                    ) {
                                        Text(
                                            text = "#${idx + 1}",
                                            color = orangeBg,
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.Bold,
                                            fontFamily = FontFamily.Monospace
                                        )
                                        Text(
                                            text = if (isShown) srv else maskServerUrl(srv),
                                            color = p.textPrimary,
                                            fontSize = 12.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                            fontFamily = FontFamily.Monospace,
                                            maxLines = 1,
                                            overflow = TextOverflow.Ellipsis,
                                            modifier = Modifier.weight(1f)
                                        )
                                        UtilButton(
                                            onClick = {
                                                revealedBackupIdx = if (isShown) null else idx
                                            },
                                            modifier = Modifier.size(26.dp),
                                            cornerRadius = 7.dp
                                        ) {
                                            Icon(
                                                imageVector = if (isShown) Icons.Rounded.VisibilityOff else Icons.Rounded.Visibility,
                                                contentDescription = Strings.tr(lang, "toggleUrlTip"),
                                                tint = p.utilBtnText,
                                                modifier = Modifier.size(14.dp)
                                            )
                                        }
                                        if (idx > 0) {
                                            UtilButton(
                                                onClick = {
                                                    val next = backupServers.toMutableList()
                                                    val tmp = next[idx]
                                                    next[idx] = next[idx - 1]
                                                    next[idx - 1] = tmp
                                                    revealedBackupIdx = null
                                                    onChangeBackups(next)
                                                },
                                                modifier = Modifier.size(26.dp),
                                                cornerRadius = 7.dp
                                            ) {
                                                Text("↑", color = p.utilBtnText, fontSize = 12.sp, fontWeight = FontWeight.Bold)
                                            }
                                        }
                                        if (idx < backupServers.lastIndex) {
                                            UtilButton(
                                                onClick = {
                                                    val next = backupServers.toMutableList()
                                                    val tmp = next[idx]
                                                    next[idx] = next[idx + 1]
                                                    next[idx + 1] = tmp
                                                    revealedBackupIdx = null
                                                    onChangeBackups(next)
                                                },
                                                modifier = Modifier.size(26.dp),
                                                cornerRadius = 7.dp
                                            ) {
                                                Text("↓", color = p.utilBtnText, fontSize = 12.sp, fontWeight = FontWeight.Bold)
                                            }
                                        }
                                        UtilButton(
                                            onClick = {
                                                val next = backupServers.filterIndexed { i, _ -> i != idx }
                                                revealedBackupIdx = null
                                                onChangeBackups(next)
                                                onNotify(Strings.tr(lang, "backupRemoved"), false)
                                            },
                                            modifier = Modifier.size(26.dp),
                                            cornerRadius = 7.dp
                                        ) {
                                            Text("×", color = p.rose, fontSize = 14.sp, fontWeight = FontWeight.Bold)
                                        }
                                    }
                                }
                            }
                        }
                    }

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        GlassInputField(
                            value = backupInput,
                            onValueChange = { backupInput = it },
                            placeholder = "https://backup.domain.com",
                            monospace = true,
                            height = 40.dp,
                            keyboardOptions = KeyboardOptions(
                                keyboardType = KeyboardType.Uri,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Done
                            ),
                            keyboardActions = KeyboardActions(onDone = { addBackup() }),
                            modifier = Modifier.weight(1f)
                        )
                        PrimaryButton(
                            text = Strings.tr(lang, "add"),
                            height = 40.dp,
                            fontSize = 13,
                            onClick = { addBackup() },
                            modifier = Modifier.width(76.dp)
                        )
                    }
                }
            }
        }
    }
}

@Composable
private fun SettingsGroup(
    title: String,
    content: @Composable ColumnScope.() -> Unit
) {
    val p = LocalIRemotePalette.current
    Column(verticalArrangement = Arrangement.spacedBy(7.dp)) {
        Text(
            text = title,
            color = p.textSectionCap,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Bold,
            letterSpacing = 0.8.sp,
            modifier = Modifier.padding(horizontal = 4.dp)
        )
        GlassCard(modifier = Modifier.fillMaxWidth(), content = content)
    }
}

@Composable
private fun SettingsToggleRow(
    label: String,
    checked: Boolean,
    enabled: Boolean = true,
    subtitle: String? = null,
    onCheckedChange: (Boolean) -> Unit
) {
    val p = LocalIRemotePalette.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .alpha(if (enabled) 1f else 0.45f)
            .padding(horizontal = 18.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 14.dp),
            verticalArrangement = Arrangement.spacedBy(3.dp)
        ) {
            Text(
                text = label,
                color = p.textPrimary,
                fontSize = 14.sp,
                fontWeight = FontWeight.Bold
            )
            if (!subtitle.isNullOrBlank()) {
                Text(
                    text = subtitle,
                    color = p.textMuted,
                    fontSize = 11.5.sp,
                    fontWeight = FontWeight.Medium,
                    lineHeight = 15.sp
                )
            }
        }
        IRemoteSwitch(
            checked = checked,
            enabled = enabled,
            onCheckedChange = onCheckedChange
        )
    }
}

@Composable
private fun SettingsSelectRow(
    label: String,
    selectedLabel: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit
) {
    val p = LocalIRemotePalette.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 18.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Text(
            text = label,
            color = p.textPrimary,
            fontSize = 14.sp,
            fontWeight = FontWeight.Bold,
            modifier = Modifier
                .weight(1f)
                .padding(end = 14.dp)
        )
        GlassDropdownSelector(
            selectedLabel = selectedLabel,
            options = options,
            onSelect = onSelect
        )
    }
}

/**
 * Exact PC `.bitrate-range` slider: sleek 6dp pill track + `#10C464` fill + 18dp crisp circular thumb.
 */
@Composable
private fun IRemoteBitrateSlider(
    progress: Float,
    onProgressChange: (Float) -> Unit
) {
    val p = LocalIRemotePalette.current
    val clamped = progress.coerceIn(0f, 1f)
    var trackWidthPx by remember { mutableIntStateOf(1) }
    val thumbSizeDp = 18.dp
    val thumbSizePx = with(LocalDensity.current) { thumbSizeDp.toPx() }
    val currentOnChange by rememberUpdatedState(onProgressChange)

    Box(
        modifier = Modifier
            .fillMaxWidth()
            .height(28.dp)
            .onSizeChanged { trackWidthPx = it.width.coerceAtLeast(1) }
            .pointerInput(Unit) {
                detectTapGestures { offset ->
                    val usable = (trackWidthPx - thumbSizePx).coerceAtLeast(1f)
                    val frac = ((offset.x - thumbSizePx / 2f) / usable).coerceIn(0f, 1f)
                    currentOnChange(frac)
                }
            }
            .pointerInput(Unit) {
                detectHorizontalDragGestures { change, _ ->
                    change.consume()
                    val usable = (trackWidthPx - thumbSizePx).coerceAtLeast(1f)
                    val frac = ((change.position.x - thumbSizePx / 2f) / usable).coerceIn(0f, 1f)
                    currentOnChange(frac)
                }
            },
        contentAlignment = Alignment.CenterStart
    ) {
        // Inactive track
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(6.dp)
                .clip(CircleShape)
                .background(p.sliderTrackBg)
        )
        // Active emerald track
        Box(
            modifier = Modifier
                .fillMaxWidth(clamped)
                .height(6.dp)
                .clip(CircleShape)
                .background(p.primary)
        )
        // Borderless crisp circular thumb with soft emerald glow shadow
        val thumbOffsetPx = ((trackWidthPx - thumbSizePx).coerceAtLeast(0f) * clamped).roundToInt()
        Box(
            modifier = Modifier
                .offset { androidx.compose.ui.unit.IntOffset(thumbOffsetPx, 0) }
                .size(thumbSizeDp)
                .shadow(
                    elevation = 5.dp,
                    shape = CircleShape,
                    ambientColor = p.primary,
                    spotColor = p.primary
                )
                .clip(CircleShape)
                .background(Color.White),
            contentAlignment = Alignment.Center
        ) {
            Box(
                modifier = Modifier
                    .size(6.dp)
                    .clip(CircleShape)
                    .background(p.primary)
            )
        }
    }
}
