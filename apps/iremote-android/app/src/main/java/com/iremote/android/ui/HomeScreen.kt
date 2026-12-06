package com.iremote.android.ui

import androidx.compose.animation.core.LinearEasing
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.Close
import androidx.compose.material.icons.rounded.Key
import androidx.compose.material.icons.rounded.Refresh
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.rotate
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.iremote.android.data.ActiveSessionInfo
import com.iremote.android.data.ClientPrefs
import com.iremote.android.data.DeviceItem
import com.iremote.android.data.HistoryViewItem

@Composable
fun HomeScreen(
    prefs: ClientPrefs,
    username: String?,
    activeSession: ActiveSessionInfo?,
    devices: List<DeviceItem>,
    history: List<HistoryViewItem>,
    connecting: Boolean,
    refreshing: Boolean,
    targetId: String,
    targetPw: String,
    isWideLayout: Boolean,
    onTargetIdChange: (String) -> Unit,
    onTargetPwChange: (String) -> Unit,
    onToggleGameMode: (Boolean) -> Unit,
    onRefresh: () -> Unit,
    onConnectManual: (id: String, pw: String) -> Unit,
    onConnectAccountDevice: (deviceId: String) -> Unit,
    onConnectHistorySaved: (deviceId: String) -> Unit,
    onFillHistoryId: (formattedId: String) -> Unit,
    onRemoveHistory: (deviceId: String) -> Unit,
    onClearHistory: () -> Unit,
    onReturnToStream: () -> Unit,
    onDisconnect: () -> Unit
) {
    val p = LocalIRemotePalette.current
    val lang = prefs.language
    val pwFocus = remember { FocusRequester() }
    val scrollState = rememberScrollState()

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
                .widthIn(max = 920.dp)
                .fillMaxWidth(),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            // Active Session Banner (when stream is active in background / returning to Home)
            if (activeSession != null) {
                GlassCard(modifier = Modifier.fillMaxWidth()) {
                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .padding(horizontal = 16.dp, vertical = 12.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Row(
                            modifier = Modifier.weight(1f),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(10.dp)
                        ) {
                            StatusDot(if (activeSession.isRelay) "relay" else "lan", size = 10.dp)
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = "${Strings.tr(lang, "activeSession")} ${activeSession.hostName}",
                                    color = p.textPrimary,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.Bold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis
                                )
                                Text(
                                    text = buildString {
                                        append(activeSession.targetAddress)
                                        activeSession.latencyMs?.let { append(" · $it ms") }
                                    },
                                    color = p.textMuted,
                                    fontSize = 12.sp,
                                    fontFamily = FontFamily.Monospace
                                )
                            }
                        }
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            PrimaryButton(
                                text = Strings.tr(lang, "returnStream"),
                                height = 34.dp,
                                fontSize = 12,
                                onClick = onReturnToStream
                            )
                            Box(
                                modifier = Modifier
                                    .height(34.dp)
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(p.roseBg)
                                    .clickable(onClick = onDisconnect)
                                    .padding(horizontal = 12.dp),
                                contentAlignment = Alignment.Center
                            ) {
                                Text(
                                    text = Strings.tr(lang, "disconnectBtn"),
                                    color = p.rose,
                                    fontSize = 12.sp,
                                    fontWeight = FontWeight.SemiBold
                                )
                            }
                        }
                    }
                }
            }

            // Card 1: Quick Connect + Game Mode (moved to right slot)
            GlassCard(modifier = Modifier.fillMaxWidth()) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(18.dp),
                    verticalArrangement = Arrangement.spacedBy(14.dp)
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.End
                    ) {
                        Text(
                            text = Strings.tr(lang, "gameMode"),
                            color = if (prefs.gameMode) p.primary else p.textMuted,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Bold
                        )
                        Spacer(Modifier.width(10.dp))
                        IRemoteSwitch(
                            checked = prefs.gameMode,
                            onCheckedChange = onToggleGameMode
                        )
                    }

                    val deviceIdTransformation = remember { DeviceIdVisualTransformation() }
                    val standaloneMode = !prefs.relayEnabled
                    if (isWideLayout) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            GlassInputField(
                                value = targetId,
                                onValueChange = { raw ->
                                    if (standaloneMode || raw.any { it == '.' || it == ':' || it.isLetter() }) {
                                        onTargetIdChange(raw.trim())
                                    } else {
                                        onTargetIdChange(raw.filter { it.isDigit() }.take(9))
                                    }
                                },
                                placeholder = if (standaloneMode) Strings.tr(lang, "idOrIpPh") else Strings.tr(lang, "idPh"),
                                monospace = true,
                                visualTransformation = if (targetId.all { it.isDigit() } && targetId.length <= 9) deviceIdTransformation else null,
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = if (standaloneMode) KeyboardType.Ascii else KeyboardType.Number,
                                    autoCorrectEnabled = false,
                                    imeAction = ImeAction.Next
                                ),
                                keyboardActions = KeyboardActions(onNext = { pwFocus.requestFocus() }),
                                modifier = Modifier.weight(5f)
                            )
                            GlassInputField(
                                value = targetPw,
                                onValueChange = onTargetPwChange,
                                placeholder = Strings.tr(lang, "pwPh"),
                                isPassword = true,
                                focusRequester = pwFocus,
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = KeyboardType.Password,
                                    autoCorrectEnabled = false,
                                    imeAction = ImeAction.Done
                                ),
                                keyboardActions = KeyboardActions(onDone = {
                                    if (!connecting) onConnectManual(targetId, targetPw)
                                }),
                                modifier = Modifier.weight(4f)
                            )
                            PrimaryButton(
                                text = if (connecting) Strings.tr(lang, "connecting") else Strings.tr(lang, "connectBtn"),
                                enabled = !connecting,
                                onClick = { onConnectManual(targetId, targetPw) },
                                modifier = Modifier.weight(3f)
                            )
                        }
                    } else {
                        GlassInputField(
                            value = targetId,
                            onValueChange = { raw ->
                                if (standaloneMode || raw.any { it == '.' || it == ':' || it.isLetter() }) {
                                    onTargetIdChange(raw.trim())
                                } else {
                                    onTargetIdChange(raw.filter { it.isDigit() }.take(9))
                                }
                            },
                            placeholder = if (standaloneMode) Strings.tr(lang, "idOrIpPh") else Strings.tr(lang, "idPh"),
                            monospace = true,
                            visualTransformation = if (targetId.all { it.isDigit() } && targetId.length <= 9) deviceIdTransformation else null,
                            keyboardOptions = KeyboardOptions(
                                keyboardType = if (standaloneMode) KeyboardType.Ascii else KeyboardType.Number,
                                autoCorrectEnabled = false,
                                imeAction = ImeAction.Next
                            ),
                            keyboardActions = KeyboardActions(onNext = { pwFocus.requestFocus() }),
                            modifier = Modifier.fillMaxWidth()
                        )
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(10.dp)
                        ) {
                            GlassInputField(
                                value = targetPw,
                                onValueChange = onTargetPwChange,
                                placeholder = Strings.tr(lang, "pwPh"),
                                isPassword = true,
                                focusRequester = pwFocus,
                                keyboardOptions = KeyboardOptions(
                                    keyboardType = KeyboardType.Password,
                                    autoCorrectEnabled = false,
                                    imeAction = ImeAction.Done
                                ),
                                keyboardActions = KeyboardActions(onDone = {
                                    if (!connecting) onConnectManual(targetId, targetPw)
                                }),
                                modifier = Modifier.weight(1.25f)
                            )
                            PrimaryButton(
                                text = if (connecting) Strings.tr(lang, "connecting") else Strings.tr(lang, "connectBtn"),
                                enabled = !connecting,
                                onClick = { onConnectManual(targetId, targetPw) },
                                modifier = Modifier.weight(1f)
                            )
                        }
                    }
                }
            }

            // Card 2 Split: Account Devices (Left) | External History (Right)
            if (isWideLayout) {
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(IntrinsicSize.Min),
                    horizontalArrangement = Arrangement.spacedBy(16.dp)
                ) {
                    AccountDevicesCard(
                        lang = lang,
                        username = username,
                        discoverLocalDevices = prefs.discoverLocalDevices,
                        devices = devices,
                        connecting = connecting,
                        refreshing = refreshing,
                        onRefresh = onRefresh,
                        onConnect = { dev ->
                            if (dev.requiresPassword) {
                                val savedHist = history.firstOrNull {
                                    it.deviceId == dev.deviceId && it.hasSavedPassword
                                }
                                if (savedHist != null) {
                                    onConnectHistorySaved(dev.deviceId)
                                } else {
                                    val curDigits = targetId.filter { it.isDigit() }
                                    val sameTarget = curDigits == dev.deviceId ||
                                        (!dev.directIp.isNullOrBlank() && targetId.trim() == dev.directIp)
                                    if (sameTarget && targetPw.isNotBlank()) {
                                        onConnectManual(dev.deviceId, targetPw)
                                    } else {
                                        onFillHistoryId(dev.deviceIdFormatted)
                                        pwFocus.requestFocus()
                                    }
                                }
                            } else {
                                onConnectAccountDevice(dev.deviceId)
                            }
                        },
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight()
                    )
                    ExternalHistoryCard(
                        lang = lang,
                        history = history,
                        connecting = connecting,
                        onConnectSaved = onConnectHistorySaved,
                        onFillId = { fmt ->
                            onFillHistoryId(fmt)
                            pwFocus.requestFocus()
                        },
                        onRemove = onRemoveHistory,
                        onClearAll = onClearHistory,
                        modifier = Modifier
                            .weight(1f)
                            .fillMaxHeight()
                    )
                }
            } else {
                AccountDevicesCard(
                    lang = lang,
                    username = username,
                    discoverLocalDevices = prefs.discoverLocalDevices,
                    devices = devices,
                    connecting = connecting,
                    refreshing = refreshing,
                    onRefresh = onRefresh,
                    onConnect = { dev ->
                        if (dev.requiresPassword) {
                            val savedHist = history.firstOrNull {
                                it.deviceId == dev.deviceId && it.hasSavedPassword
                            }
                            if (savedHist != null) {
                                onConnectHistorySaved(dev.deviceId)
                            } else {
                                val curDigits = targetId.filter { it.isDigit() }
                                val sameTarget = curDigits == dev.deviceId ||
                                    (!dev.directIp.isNullOrBlank() && targetId.trim() == dev.directIp)
                                if (sameTarget && targetPw.isNotBlank()) {
                                    onConnectManual(dev.deviceId, targetPw)
                                } else {
                                    onFillHistoryId(dev.deviceIdFormatted)
                                    pwFocus.requestFocus()
                                }
                            }
                        } else {
                            onConnectAccountDevice(dev.deviceId)
                        }
                    },
                    modifier = Modifier.fillMaxWidth()
                )
                ExternalHistoryCard(
                    lang = lang,
                    history = history,
                    connecting = connecting,
                    onConnectSaved = onConnectHistorySaved,
                    onFillId = { fmt ->
                        onFillHistoryId(fmt)
                        pwFocus.requestFocus()
                    },
                    onRemove = onRemoveHistory,
                    onClearAll = onClearHistory,
                    modifier = Modifier.fillMaxWidth()
                )
            }

            Spacer(Modifier.height(16.dp))
        }
    }
}

@Composable
private fun AccountDevicesCard(
    lang: String,
    username: String?,
    discoverLocalDevices: Boolean,
    devices: List<DeviceItem>,
    connecting: Boolean,
    refreshing: Boolean,
    onRefresh: () -> Unit,
    onConnect: (DeviceItem) -> Unit,
    modifier: Modifier = Modifier
) {
    val p = LocalIRemotePalette.current
    val infinite = rememberInfiniteTransition(label = "refreshSpin")
    val spinDeg by infinite.animateFloat(
        initialValue = 0f,
        targetValue = 360f,
        animationSpec = infiniteRepeatable(tween(750, easing = LinearEasing), RepeatMode.Restart),
        label = "deg"
    )

    GlassCard(modifier = modifier) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 28.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = Strings.tr(lang, "accountDevices"),
                    color = p.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Bold
                )
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp)
                ) {
                    LegendPill("lan", Strings.tr(lang, "dotLan"))
                    LegendPill("relay", "Relay")
                    UtilButton(
                        onClick = onRefresh,
                        cornerRadius = 7.dp,
                        modifier = Modifier.size(28.dp)
                    ) {
                        Icon(
                            imageVector = Icons.Rounded.Refresh,
                            contentDescription = Strings.tr(lang, "refreshTip"),
                            tint = p.utilBtnText,
                            modifier = Modifier
                                .size(16.dp)
                                .rotate(if (refreshing) spinDeg else 0f)
                        )
                    }
                }
            }

            if (devices.isEmpty()) {
                val emptyText = when {
                    username != null -> Strings.tr(lang, "noDevices")
                    discoverLocalDevices -> Strings.tr(lang, "noLocalDevices")
                    else -> Strings.tr(lang, "localDiscoverOffHint")
                }
                EmptyStateBox(emptyText)
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    devices.forEach { d ->
                        val offline = d.statusKind == "offline"
                        GlassSubCard(modifier = Modifier.fillMaxWidth()) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 12.dp, vertical = 10.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Row(
                                    modifier = Modifier.weight(1f),
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                                ) {
                                    StatusDot(d.statusKind, size = 9.dp)
                                    Column(modifier = Modifier.weight(1f)) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                                        ) {
                                            Text(
                                                text = d.name,
                                                color = if (offline) p.textOffline else p.textPrimary,
                                                fontSize = 14.sp,
                                                fontWeight = FontWeight.Bold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.weight(1f, fill = false)
                                            )
                                            if (d.isLocal) {
                                                Box(
                                                    modifier = Modifier
                                                        .clip(RoundedCornerShape(6.dp))
                                                        .background(p.utilBtnBg)
                                                        .padding(horizontal = 6.dp, vertical = 2.dp)
                                                ) {
                                                    Text(
                                                        text = Strings.tr(lang, "localBadge"),
                                                        color = p.textMuted,
                                                        fontSize = 10.sp,
                                                        fontWeight = FontWeight.Bold
                                                    )
                                                }
                                            }
                                        }
                                        Text(
                                            text = d.deviceIdFormatted,
                                            color = p.textNote,
                                            fontSize = 11.5.sp,
                                            fontFamily = FontFamily.Monospace
                                        )
                                    }
                                }
                                Spacer(Modifier.width(10.dp))
                                PrimaryButton(
                                    text = Strings.tr(lang, "connectBtn"),
                                    enabled = !offline && !connecting,
                                    height = 34.dp,
                                    fontSize = 13,
                                    onClick = { onConnect(d) }
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun ExternalHistoryCard(
    lang: String,
    history: List<HistoryViewItem>,
    connecting: Boolean,
    onConnectSaved: (deviceId: String) -> Unit,
    onFillId: (formattedId: String) -> Unit,
    onRemove: (deviceId: String) -> Unit,
    onClearAll: () -> Unit,
    modifier: Modifier = Modifier
) {
    val p = LocalIRemotePalette.current
    GlassCard(modifier = modifier) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(18.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp)
        ) {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .heightIn(min = 28.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Text(
                    text = Strings.tr(lang, "historyTitle"),
                    color = p.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Bold
                )
                if (history.isNotEmpty()) {
                    UtilButton(
                        onClick = onClearAll,
                        cornerRadius = 7.dp,
                        modifier = Modifier.height(28.dp)
                    ) {
                        Text(
                            text = Strings.tr(lang, "clearHistory"),
                            color = p.utilBtnText,
                            fontSize = 11.5.sp,
                            fontWeight = FontWeight.SemiBold,
                            modifier = Modifier.padding(horizontal = 10.dp)
                        )
                    }
                }
            }

            if (history.isEmpty()) {
                EmptyStateBox(Strings.tr(lang, "noHistory"))
            } else {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    history.forEach { h ->
                        val offline = h.statusKind == "offline"
                        GlassSubCard(modifier = Modifier.fillMaxWidth()) {
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(horizontal = 12.dp, vertical = 9.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Row(
                                    modifier = Modifier
                                        .weight(1f)
                                        .clickable(enabled = !h.hasSavedPassword) {
                                            onFillId(h.deviceIdFormatted)
                                        },
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(10.dp)
                                ) {
                                    StatusDot(h.statusKind, size = 9.dp)
                                    Column(modifier = Modifier.weight(1f)) {
                                        Row(
                                            verticalAlignment = Alignment.CenterVertically,
                                            horizontalArrangement = Arrangement.spacedBy(5.dp)
                                        ) {
                                            Text(
                                                text = h.hostName,
                                                color = if (offline) p.textOffline else p.textPrimary,
                                                fontSize = 13.5.sp,
                                                fontWeight = FontWeight.Bold,
                                                maxLines = 1,
                                                overflow = TextOverflow.Ellipsis,
                                                modifier = Modifier.weight(1f, fill = false)
                                            )
                                            if (h.hasSavedPassword) {
                                                Icon(
                                                    imageVector = Icons.Rounded.Key,
                                                    contentDescription = null,
                                                    tint = p.versionAccent,
                                                    modifier = Modifier.size(14.dp)
                                                )
                                            }
                                        }
                                        Text(
                                            text = h.deviceIdFormatted,
                                            color = p.textNote,
                                            fontSize = 11.5.sp,
                                            fontFamily = FontFamily.Monospace
                                        )
                                    }
                                }

                                Row(
                                    verticalAlignment = Alignment.CenterVertically,
                                    horizontalArrangement = Arrangement.spacedBy(6.dp)
                                ) {
                                    if (h.hasSavedPassword) {
                                        PrimaryButton(
                                            text = Strings.tr(lang, "connectBtn"),
                                            enabled = !offline && !connecting,
                                            height = 32.dp,
                                            fontSize = 12,
                                            onClick = { onConnectSaved(h.deviceId) }
                                        )
                                    } else {
                                        UtilButton(
                                            onClick = { onFillId(h.deviceIdFormatted) },
                                            modifier = Modifier.height(32.dp)
                                        ) {
                                            Text(
                                                text = Strings.tr(lang, "fillIdBtn"),
                                                color = p.utilBtnText,
                                                fontSize = 12.sp,
                                                fontWeight = FontWeight.SemiBold,
                                                modifier = Modifier.padding(horizontal = 10.dp)
                                            )
                                        }
                                    }
                                    Box(
                                        modifier = Modifier
                                            .size(28.dp)
                                            .clip(RoundedCornerShape(7.dp))
                                            .clickable { onRemove(h.deviceId) },
                                        contentAlignment = Alignment.Center
                                    ) {
                                        Icon(
                                            imageVector = Icons.Rounded.Close,
                                            contentDescription = null,
                                            tint = p.textMuted,
                                            modifier = Modifier.size(15.dp)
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
}

@Composable
private fun LegendPill(kind: String, label: String) {
    val p = LocalIRemotePalette.current
    Row(
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        StatusDot(kind, size = 7.dp)
        Text(
            text = label,
            color = p.textMuted,
            fontSize = 11.sp,
            fontWeight = FontWeight.SemiBold
        )
    }
}

@Composable
private fun EmptyStateBox(text: String) {
    val p = LocalIRemotePalette.current
    GlassSubCard(
        modifier = Modifier
            .fillMaxWidth()
            .defaultMinSize(minHeight = 96.dp)
    ) {
        Text(
            text = text,
            color = p.textMuted,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium,
            textAlign = TextAlign.Center,
            modifier = Modifier
                .align(Alignment.Center)
                .padding(horizontal = 16.dp, vertical = 20.dp)
        )
    }
}
