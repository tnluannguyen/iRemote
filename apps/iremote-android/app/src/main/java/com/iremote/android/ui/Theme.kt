package com.iremote.android.ui

import androidx.compose.runtime.Immutable
import androidx.compose.runtime.staticCompositionLocalOf
import androidx.compose.ui.graphics.Color

/**
 * 100% Pixel-Matched color tokens directly ported from PC `apps/iremote-desktop/src/index.css`.
 */
@Immutable
data class IRemotePalette(
    val isDark: Boolean,
    val textPrimary: Color,
    val textMuted: Color,
    val textNote: Color,
    val textOffline: Color,
    val textSectionCap: Color,
    val glassCardTop: Color,
    val glassCardBottom: Color,
    val glassSub: Color,
    val popoverBg: Color,
    val fieldBg: Color,
    val fieldPlaceholder: Color,
    val fieldFocusBg: Color,
    val utilBtnBg: Color,
    val utilBtnText: Color,
    val primary: Color,
    val primaryDisabledBg: Color,
    val primaryDisabledText: Color,
    val versionAccent: Color,
    val hairline: Color,
    val switchOffBg: Color,
    val sliderTrackBg: Color,
    val dotLan: Color,
    val dotRelay: Color,
    val dotOffline: Color,
    val rose: Color,
    val roseBg: Color,
    val amber: Color
)

val LightPalette = IRemotePalette(
    isDark = false,
    textPrimary = Color(0xFF09090B),
    textMuted = Color(0xFF273142),
    textNote = Color(0xFF475569),
    textOffline = Color(0xFF526075),
    textSectionCap = Color(0xFF3B465C),
    glassCardTop = Color(0xBAFFFFFF),       // soft borderless frosted glass white
    glassCardBottom = Color(0x8CFFFFFF),
    glassSub = Color(0x8AFFFFFF),
    popoverBg = Color(0xFCFFFFFF),
    fieldBg = Color(0xB8F1F5FB),
    fieldPlaceholder = Color(0xFF475569),
    fieldFocusBg = Color(0xF5FFFFFF),
    utilBtnBg = Color(0x7AFFFFFF),
    utilBtnText = Color(0xFF1E293B),
    primary = Color(0xFF10C464),
    primaryDisabledBg = Color(0x140F172A),
    primaryDisabledText = Color(0xFF64748B),
    versionAccent = Color(0xFF047857),
    hairline = Color(0x180F172A),
    switchOffBg = Color(0x300F172A),
    sliderTrackBg = Color(0x240F172A),
    dotLan = Color(0xFF10C464),
    dotRelay = Color(0xFFF59E0B),
    dotOffline = Color(0xFF94A3B8),
    rose = Color(0xFFE11D48),
    roseBg = Color(0x24F43F5E),
    amber = Color(0xFFD97706)
)

val DarkPalette = IRemotePalette(
    isDark = true,
    textPrimary = Color(0xFFFFFFFF),
    textMuted = Color(0xFFCFD3E0),
    textNote = Color(0xFFA6AEC4),
    textOffline = Color(0xFF8C92A4),
    textSectionCap = Color(0xFFB8BFD0),
    glassCardTop = Color(0xC71B1E2B),
    glassCardBottom = Color(0xB8131520),
    glassSub = Color(0x960D0F18),
    popoverBg = Color(0xF8141722),
    fieldBg = Color(0xB80B0D14),
    fieldPlaceholder = Color(0xFF9CA3AF),
    fieldFocusBg = Color(0xFA131724),
    utilBtnBg = Color(0x12FFFFFF),
    utilBtnText = Color(0xFFE4E6EF),
    primary = Color(0xFF10C464),
    primaryDisabledBg = Color(0x12FFFFFF),
    primaryDisabledText = Color(0xFF7D8498),
    versionAccent = Color(0xFF34E085),
    hairline = Color(0x17FFFFFF),
    switchOffBg = Color(0x29FFFFFF),
    sliderTrackBg = Color(0x24FFFFFF),
    dotLan = Color(0xFF10C464),
    dotRelay = Color(0xFFFBBF24),
    dotOffline = Color(0xFF64748B),
    rose = Color(0xFFFB7185),
    roseBg = Color(0x33F43F5E),
    amber = Color(0xFFFBBF24)
)

val LocalIRemotePalette = staticCompositionLocalOf { LightPalette }
