package com.iremote.android.ui

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.OffsetMapping
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.TransformedText
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp

/**
 * Exact PC `app-shell` multi-orb Frosted Light / Obsidian Dark ambient background.
 */
@Composable
fun GlassAppShell(
    isDark: Boolean,
    modifier: Modifier = Modifier,
    content: @Composable BoxScope.() -> Unit
) {
    Box(modifier = modifier.fillMaxSize()) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val w = size.width
            val h = size.height
            if (isDark) {
                drawRect(
                    brush = Brush.linearGradient(
                        colors = listOf(Color(0xFF0B0A12), Color(0xFF09090F), Color(0xFF08090E)),
                        start = Offset.Zero,
                        end = Offset(w, h)
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0x5C10344E), Color.Transparent),
                        center = Offset(w * 0.10f, h * 0.92f),
                        radius = maxOf(w, h) * 0.65f
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0x572E184A), Color.Transparent),
                        center = Offset(w * 0.90f, h * 0.08f),
                        radius = maxOf(w, h) * 0.62f
                    )
                )
            } else {
                drawRect(
                    brush = Brush.linearGradient(
                        colors = listOf(Color(0xFFDDE1F9), Color(0xFFE1EAF9), Color(0xFFEEE6DE)),
                        start = Offset.Zero,
                        end = Offset(w, h)
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0xC77DD8FA), Color.Transparent),
                        center = Offset(w * 0.10f, h * 0.88f),
                        radius = maxOf(w, h) * 0.62f
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0xD1C4BCFC), Color.Transparent),
                        center = Offset(w * 0.24f, h * 0.12f),
                        radius = maxOf(w, h) * 0.64f
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0xB8CEC6FA), Color.Transparent),
                        center = Offset(w * 0.88f, h * 0.16f),
                        radius = maxOf(w, h) * 0.64f
                    )
                )
                drawRect(
                    brush = Brush.radialGradient(
                        colors = listOf(Color(0xC2F6D4B6), Color.Transparent),
                        center = Offset(w * 0.86f, h * 0.86f),
                        radius = maxOf(w, h) * 0.64f
                    )
                )
            }
        }
        content()
    }
}

@Composable
fun GlassCard(
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 18.dp,
    content: @Composable ColumnScope.() -> Unit
) {
    val p = LocalIRemotePalette.current
    val shape = RoundedCornerShape(cornerRadius)
    Column(
        modifier = modifier
            .shadow(
                elevation = if (p.isDark) 8.dp else 4.dp,
                shape = shape,
                ambientColor = if (p.isDark) Color(0x3D000000) else Color(0x0E0F172A),
                spotColor = if (p.isDark) Color(0x47000000) else Color(0x120F172A)
            )
            .clip(shape)
            .background(
                Brush.linearGradient(listOf(p.glassCardTop, p.glassCardBottom))
            ),
        content = content
    )
}

@Composable
fun GlassSubCard(
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 13.dp,
    content: @Composable BoxScope.() -> Unit
) {
    val p = LocalIRemotePalette.current
    val shape = RoundedCornerShape(cornerRadius)
    Box(
        modifier = modifier
            .clip(shape)
            .background(p.glassSub),
        content = content
    )
}

@Composable
fun HairlineDivider(horizontalInset: Dp = 16.dp) {
    val p = LocalIRemotePalette.current
    val softLine = p.hairline.copy(alpha = p.hairline.alpha * 0.55f)
    Box(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = horizontalInset)
            .height(0.5.dp)
            .background(
                Brush.horizontalGradient(
                    listOf(Color.Transparent, softLine, softLine, Color.Transparent)
                )
            )
    )
}

/**
 * Exact PC iRemote pill ToggleSwitch (40dp x 22dp, emerald active track, crisp white thumb).
 */
@Composable
fun IRemoteSwitch(
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
    enabled: Boolean = true
) {
    val p = LocalIRemotePalette.current
    val trackColor by animateColorAsState(
        targetValue = if (checked) p.primary else p.switchOffBg,
        animationSpec = tween(160),
        label = "swTrack"
    )
    val thumbOffset by animateDpAsState(
        targetValue = if (checked) 20.dp else 2.dp,
        animationSpec = tween(160),
        label = "swThumb"
    )

    Box(
        modifier = Modifier
            .width(40.dp)
            .height(22.dp)
            .alpha(if (enabled) 1f else 0.45f)
            .clip(CircleShape)
            .background(trackColor)
            .clickable(
                enabled = enabled,
                indication = null,
                interactionSource = remember { MutableInteractionSource() }
            ) { onCheckedChange(!checked) }
            .padding(vertical = 2.dp),
        contentAlignment = Alignment.CenterStart
    ) {
        Box(
            modifier = Modifier
                .offset(x = thumbOffset)
                .size(18.dp)
                .shadow(2.dp, CircleShape)
                .clip(CircleShape)
                .background(Color.White)
        )
    }
}

/**
 * VisualTransformation grouping 9 raw digits as "123 456 789" without mutating the underlying
 * BasicTextField string, eliminating cursor jumps and IME composition bugs on Samsung HoneyBoard/Gboard.
 */
class DeviceIdVisualTransformation : VisualTransformation {
    override fun filter(text: AnnotatedString): TransformedText {
        val digits = text.text
        val formatted = buildString {
            for (i in digits.indices) {
                if (i == 3 || i == 6) append(' ')
                append(digits[i])
            }
        }
        val offsetMapping = object : OffsetMapping {
            override fun originalToTransformed(offset: Int): Int {
                val clamped = offset.coerceIn(0, digits.length)
                val out = when {
                    clamped <= 3 -> clamped
                    clamped <= 6 -> clamped + 1
                    else -> clamped + 2
                }
                return out.coerceIn(0, formatted.length)
            }

            override fun transformedToOriginal(offset: Int): Int {
                val clamped = offset.coerceIn(0, formatted.length)
                val out = when {
                    clamped <= 3 -> clamped
                    clamped <= 7 -> clamped - 1
                    else -> clamped - 2
                }
                return out.coerceIn(0, digits.length)
            }
        }
        return TransformedText(AnnotatedString(formatted), offsetMapping)
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
fun GlassInputField(
    value: String,
    onValueChange: (String) -> Unit,
    placeholder: String,
    modifier: Modifier = Modifier,
    height: Dp = 44.dp,
    isPassword: Boolean = false,
    monospace: Boolean = false,
    visualTransformation: VisualTransformation? = null,
    focusRequester: FocusRequester? = null,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default,
    keyboardActions: KeyboardActions = KeyboardActions.Default,
    onFocusChange: ((Boolean) -> Unit)? = null,
    trailing: (@Composable () -> Unit)? = null
) {
    val p = LocalIRemotePalette.current
    var focused by remember { mutableStateOf(false) }
    val internalFocus = remember { FocusRequester() }
    val effectiveFocus = focusRequester ?: internalFocus
    val bringIntoViewRequester = remember { BringIntoViewRequester() }
    val shape = RoundedCornerShape(12.dp)
    val bgColor by animateColorAsState(
        targetValue = if (focused) p.fieldFocusBg else p.fieldBg,
        animationSpec = tween(160),
        label = "fieldBg"
    )
    val effectiveVisual = visualTransformation
        ?: if (isPassword) PasswordVisualTransformation() else VisualTransformation.None

    LaunchedEffect(focused) {
        if (focused) {
            kotlinx.coroutines.delay(180L)
            try {
                bringIntoViewRequester.bringIntoView()
            } catch (_: Throwable) {}
        }
    }

    Row(
        modifier = modifier
            .height(height)
            .bringIntoViewRequester(bringIntoViewRequester)
            .clip(shape)
            .background(bgColor)
            .padding(start = 13.dp, end = if (trailing != null) 6.dp else 13.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        BasicTextField(
            value = value,
            onValueChange = onValueChange,
            singleLine = true,
            visualTransformation = effectiveVisual,
            keyboardOptions = keyboardOptions,
            keyboardActions = keyboardActions,
            cursorBrush = SolidColor(p.primary),
            textStyle = TextStyle(
                color = p.textPrimary,
                fontSize = 14.5.sp,
                fontWeight = FontWeight.SemiBold,
                fontFamily = if (monospace) FontFamily.Monospace else FontFamily.SansSerif,
                letterSpacing = if (monospace) 0.8.sp else 0.sp
            ),
            modifier = Modifier
                .weight(1f)
                .fillMaxHeight()
                .focusRequester(effectiveFocus)
                .onFocusChanged {
                    focused = it.isFocused
                    onFocusChange?.invoke(it.isFocused)
                },
            decorationBox = { inner ->
                Box(
                    modifier = Modifier.fillMaxSize(),
                    contentAlignment = Alignment.CenterStart
                ) {
                    if (value.isEmpty()) {
                        Text(
                            text = placeholder,
                            color = p.fieldPlaceholder,
                            fontSize = 14.sp,
                            fontWeight = FontWeight.Medium,
                            fontFamily = if (monospace) FontFamily.Monospace else FontFamily.SansSerif
                        )
                    }
                    inner()
                }
            }
        )
        if (trailing != null) {
            trailing()
        }
    }
}

@Composable
fun PrimaryButton(
    text: String,
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    height: Dp = 44.dp,
    fontSize: Int = 14
) {
    val p = LocalIRemotePalette.current
    val shape = RoundedCornerShape(10.dp)
    Box(
        modifier = modifier
            .height(height)
            .clip(shape)
            .background(if (enabled) p.primary else p.primaryDisabledBg)
            .clickable(enabled = enabled, onClick = onClick)
            .padding(horizontal = 14.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            text = text,
            color = if (enabled) Color.White else p.primaryDisabledText,
            fontSize = fontSize.sp,
            fontWeight = FontWeight.Bold,
            maxLines = 1
        )
    }
}

@Composable
fun UtilButton(
    onClick: () -> Unit,
    modifier: Modifier = Modifier,
    cornerRadius: Dp = 10.dp,
    content: @Composable BoxScope.() -> Unit
) {
    val p = LocalIRemotePalette.current
    val shape = RoundedCornerShape(cornerRadius)
    Box(
        modifier = modifier
            .clip(shape)
            .background(p.utilBtnBg)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center,
        content = content
    )
}

@Composable
fun GlassDropdownSelector(
    selectedLabel: String,
    options: List<Pair<String, String>>,
    onSelect: (String) -> Unit,
    modifier: Modifier = Modifier
) {
    val p = LocalIRemotePalette.current
    var expanded by remember { mutableStateOf(false) }
    val shape = RoundedCornerShape(10.dp)

    Box(modifier = modifier) {
        Row(
            modifier = Modifier
                .height(34.dp)
                .widthIn(min = 132.dp)
                .clip(shape)
                .background(p.fieldBg)
                .clickable { expanded = true }
                .padding(start = 12.dp, end = 8.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Text(
                text = selectedLabel,
                color = p.textPrimary,
                fontSize = 13.sp,
                fontWeight = FontWeight.SemiBold,
                maxLines = 1
            )
            Spacer(Modifier.width(6.dp))
            Icon(
                imageVector = Icons.Rounded.KeyboardArrowDown,
                contentDescription = null,
                tint = p.textMuted,
                modifier = Modifier.size(18.dp)
            )
        }

        DropdownMenu(
            expanded = expanded,
            onDismissRequest = { expanded = false },
            containerColor = p.popoverBg,
            tonalElevation = 0.dp,
            shadowElevation = 8.dp,
            shape = RoundedCornerShape(12.dp)
        ) {
            options.forEach { (value, label) ->
                DropdownMenuItem(
                    text = {
                        Text(
                            text = label,
                            color = p.textPrimary,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.SemiBold
                        )
                    },
                    onClick = {
                        expanded = false
                        onSelect(value)
                    }
                )
            }
        }
    }
}

@Composable
fun StatusDot(statusKind: String, size: Dp = 9.dp) {
    val p = LocalIRemotePalette.current
    val color = when (statusKind) {
        "lan" -> p.dotLan
        "relay" -> p.dotRelay
        else -> p.dotOffline
    }
    Box(
        modifier = Modifier
            .size(size)
            .clip(CircleShape)
            .background(color)
    )
}
