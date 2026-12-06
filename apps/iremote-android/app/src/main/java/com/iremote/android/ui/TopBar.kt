package com.iremote.android.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.ArrowBack
import androidx.compose.material.icons.automirrored.rounded.Logout
import androidx.compose.material.icons.rounded.DarkMode
import androidx.compose.material.icons.rounded.LightMode
import androidx.compose.material.icons.rounded.Person
import androidx.compose.material.icons.rounded.Settings
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.foundation.interaction.MutableInteractionSource

@Composable
fun IRemoteTopBar(
    appVersion: String,
    settingsOpen: Boolean,
    username: String?,
    lang: String,
    isDark: Boolean,
    horizontalPadding: androidx.compose.ui.unit.Dp,
    onOpenSettings: () -> Unit,
    onCloseSettings: () -> Unit,
    onToggleTheme: () -> Unit,
    onToggleLang: () -> Unit,
    onLogin: suspend (username: String, password: String, totp: String) -> String?,
    onLogout: () -> Unit
) {
    val p = LocalIRemotePalette.current
    var userOpen by remember { mutableStateOf(false) }

    if (settingsOpen) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .height(54.dp)
                .padding(horizontal = horizontalPadding),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Row(
                modifier = Modifier
                    .clip(RoundedCornerShape(8.dp))
                    .clickable(onClick = onCloseSettings)
                    .padding(horizontal = 4.dp, vertical = 6.dp),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)
            ) {
                Icon(
                    imageVector = Icons.AutoMirrored.Rounded.ArrowBack,
                    contentDescription = null,
                    tint = p.textPrimary,
                    modifier = Modifier.size(20.dp)
                )
                Text(
                    text = Strings.tr(lang, "settingsTitle"),
                    color = p.textPrimary,
                    fontSize = 15.5.sp,
                    fontWeight = FontWeight.Bold
                )
            }
        }
        return
    }

    Row(
        modifier = Modifier
            .fillMaxWidth()
            .height(54.dp)
            .padding(horizontal = horizontalPadding),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Text(
            text = "iRemote",
            color = p.textPrimary,
            fontSize = 16.sp,
            fontWeight = FontWeight.Bold,
            letterSpacing = (-0.2).sp
        )

        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(6.dp)
        ) {
            // Account Icon + Popover
            Box {
                UtilButton(
                    onClick = { userOpen = !userOpen },
                    modifier = Modifier.size(34.dp)
                ) {
                    Icon(
                        imageVector = Icons.Rounded.Person,
                        contentDescription = Strings.tr(lang, "accountLbl"),
                        tint = if (username != null) p.primary else p.utilBtnText,
                        modifier = Modifier.size(18.dp)
                    )
                    if (username != null) {
                        Box(
                            modifier = Modifier
                                .align(Alignment.TopEnd)
                                .padding(top = 5.dp, end = 5.dp)
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(p.primary)
                        )
                    }
                }

                if (userOpen) {
                    AccountPopover(
                        appVersion = appVersion,
                        username = username,
                        lang = lang,
                        horizontalPadding = horizontalPadding,
                        onDismiss = { userOpen = false },
                        onLogin = onLogin,
                        onLogout = {
                            userOpen = false
                            onLogout()
                        }
                    )
                }
            }

            // Settings Gear
            UtilButton(
                onClick = onOpenSettings,
                modifier = Modifier.size(34.dp)
            ) {
                Icon(
                    imageVector = Icons.Rounded.Settings,
                    contentDescription = Strings.tr(lang, "settingsTitle"),
                    tint = p.utilBtnText,
                    modifier = Modifier.size(18.dp)
                )
            }

            // Dark / Light Toggle
            UtilButton(
                onClick = onToggleTheme,
                modifier = Modifier.size(34.dp)
            ) {
                Icon(
                    imageVector = if (isDark) Icons.Rounded.DarkMode else Icons.Rounded.LightMode,
                    contentDescription = Strings.tr(lang, "themeTip"),
                    tint = p.utilBtnText,
                    modifier = Modifier.size(18.dp)
                )
            }

            // VI / EN Toggle
            UtilButton(
                onClick = onToggleLang,
                modifier = Modifier
                    .height(34.dp)
                    .padding(horizontal = 0.dp)
                    .widthIn(min = 38.dp)
            ) {
                Text(
                    text = lang.uppercase(),
                    color = p.utilBtnText,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.Bold,
                    fontFamily = FontFamily.Monospace,
                    modifier = Modifier.padding(horizontal = 9.dp)
                )
            }
        }
    }
}

@Composable
private fun AccountPopover(
    appVersion: String,
    username: String?,
    lang: String,
    horizontalPadding: androidx.compose.ui.unit.Dp,
    onDismiss: () -> Unit,
    onLogin: suspend (username: String, password: String, totp: String) -> String?,
    onLogout: () -> Unit
) {
    val p = LocalIRemotePalette.current
    var uInput by remember { mutableStateOf("") }
    var pInput by remember { mutableStateOf("") }
    var totpInput by remember { mutableStateOf("") }
    var busy by remember { mutableStateOf(false) }
    var err by remember { mutableStateOf<String?>(null) }
    var submitTrigger by remember { mutableIntStateOf(0) }

    LaunchedEffect(submitTrigger) {
        if (submitTrigger == 0) return@LaunchedEffect
        if (uInput.isBlank() || pInput.isEmpty()) return@LaunchedEffect
        busy = true
        err = null
        val errMsg = onLogin(uInput.trim(), pInput, totpInput.trim())
        busy = false
        if (errMsg == null) {
            pInput = ""
            totpInput = ""
            onDismiss()
        } else {
            err = errMsg
        }
    }

    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(
            usePlatformDefaultWidth = false,
            decorFitsSystemWindows = false
        )
    ) {
        val shape = RoundedCornerShape(14.dp)
        Box(
            modifier = Modifier
                .fillMaxSize()
                .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
                .imePadding()
        ) {
            // Transparent scrim outside popover card so outside tap dismisses while card inputs keep native Long-Press Paste toolbar
            Box(
                modifier = Modifier
                    .matchParentSize()
                    .clickable(
                        indication = null,
                        interactionSource = remember { MutableInteractionSource() },
                        onClick = onDismiss
                    )
            )
            Column(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(top = 56.dp, end = horizontalPadding, bottom = 12.dp)
                    .width(264.dp)
                    .shadow(
                        elevation = 14.dp,
                        shape = shape,
                        ambientColor = if (p.isDark) androidx.compose.ui.graphics.Color(0x55000000) else androidx.compose.ui.graphics.Color(0x160F172A),
                        spotColor = if (p.isDark) androidx.compose.ui.graphics.Color(0x66000000) else androidx.compose.ui.graphics.Color(0x1C0F172A)
                    )
                    .clip(shape)
                    .background(p.popoverBg)
                    .verticalScroll(rememberScrollState())
                    .padding(16.dp)
            ) {
            if (username != null) {
                Text(
                    text = Strings.tr(lang, "accountLbl").uppercase(),
                    color = p.textMuted,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    letterSpacing = 0.6.sp
                )
                Text(
                    text = username,
                    color = p.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.Bold,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                    modifier = Modifier.padding(top = 2.dp)
                )
                Text(
                    text = "${Strings.tr(lang, "versionLbl")}: $appVersion",
                    color = p.versionAccent,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    modifier = Modifier.padding(top = 2.dp, bottom = 10.dp)
                )
                HairlineDivider(horizontalInset = 0.dp)
                Spacer(Modifier.height(10.dp))
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(8.dp))
                        .clickable(onClick = onLogout)
                        .padding(vertical = 6.dp),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(
                        text = Strings.tr(lang, "signOut"),
                        color = p.rose,
                        fontSize = 13.5.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                    Icon(
                        imageVector = Icons.AutoMirrored.Rounded.Logout,
                        contentDescription = null,
                        tint = p.rose,
                        modifier = Modifier.size(16.dp)
                    )
                }
            } else {
                Text(
                    text = Strings.tr(lang, "signInTitle"),
                    color = p.textPrimary,
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.Bold
                )
                Spacer(Modifier.height(10.dp))
                val pwFocus = remember { FocusRequester() }
                val totpFocus = remember { FocusRequester() }
                GlassInputField(
                    value = uInput,
                    onValueChange = { uInput = it },
                    placeholder = Strings.tr(lang, "usernamePh"),
                    height = 38.dp,
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Ascii,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Next
                    ),
                    keyboardActions = KeyboardActions(onNext = { pwFocus.requestFocus() }),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(8.dp))
                GlassInputField(
                    value = pInput,
                    onValueChange = { pInput = it },
                    placeholder = Strings.tr(lang, "passwordPh"),
                    height = 38.dp,
                    isPassword = true,
                    focusRequester = pwFocus,
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Password,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Next
                    ),
                    keyboardActions = KeyboardActions(onNext = { totpFocus.requestFocus() }),
                    modifier = Modifier.fillMaxWidth()
                )
                Spacer(Modifier.height(8.dp))
                GlassInputField(
                    value = totpInput,
                    onValueChange = { totpInput = it.filter { c -> c.isDigit() }.take(6) },
                    placeholder = Strings.tr(lang, "totpPh"),
                    height = 36.dp,
                    monospace = true,
                    focusRequester = totpFocus,
                    keyboardOptions = KeyboardOptions(
                        keyboardType = KeyboardType.Number,
                        autoCorrectEnabled = false,
                        imeAction = ImeAction.Done
                    ),
                    keyboardActions = KeyboardActions(onDone = {
                        if (!busy) submitTrigger++
                    }),
                    modifier = Modifier.fillMaxWidth()
                )
                if (!err.isNullOrBlank()) {
                    Text(
                        text = err!!,
                        color = p.rose,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                        modifier = Modifier.padding(top = 6.dp)
                    )
                }
                Spacer(Modifier.height(10.dp))
                PrimaryButton(
                    text = if (busy) Strings.tr(lang, "signingIn") else Strings.tr(lang, "signInBtn"),
                    enabled = !busy && uInput.isNotBlank() && pInput.isNotEmpty(),
                    height = 38.dp,
                    fontSize = 13,
                    onClick = { if (!busy) submitTrigger++ },
                    modifier = Modifier.fillMaxWidth()
                )
                Text(
                    text = "${Strings.tr(lang, "versionLbl")}: $appVersion",
                    color = p.versionAccent,
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    textAlign = TextAlign.Center,
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(top = 8.dp)
                )
            }
        }
        }
    }
}
