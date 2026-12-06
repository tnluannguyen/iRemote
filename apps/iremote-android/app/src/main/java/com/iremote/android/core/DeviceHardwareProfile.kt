package com.iremote.android.core

import android.content.Context
import android.hardware.display.DisplayManager
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaFormat
import android.os.Build
import android.view.Display
import com.iremote.android.stream.DisplayRefreshController

enum class SocVendor {
    QUALCOMM_SNAPDRAGON,
    MEDIATEK_DIMENSITY,
    MEDIATEK_HELIO,
    SAMSUNG_EXYNOS,
    GOOGLE_TENSOR,
    HISILICON_KIRIN,
    UNISOC_SPREADTRUM,
    NVIDIA_TEGRA,
    ROCKCHIP,
    AMLOGIC,
    ALLWINNER,
    X86_PC,
    GENERIC
}

enum class SnapdragonTier {
    NONE,
    FLAGSHIP,
    MIDRANGE,
    LEGACY
}

enum class FormatConfigTier {
    FULL_CHIPSET,
    STANDARD_LOW_LATENCY,
    SAFE_COMPAT
}

data class DecoderCandidate(
    val name: String,
    val mimeType: String,
    val isHardware: Boolean,
    val isDedicatedLowLatency: Boolean,
    val supportsLowLatencyFeature: Boolean,
    val supportsAdaptivePlayback: Boolean,
    val supports10Bit: Boolean,
    val maxWidth: Int,
    val maxHeight: Int,
    val maxFps: Int,
    val score: Int
)

data class DeviceHardwareProfile(
    val vendor: SocVendor,
    val isFlagshipTier: Boolean,
    val snapdragonTier: SnapdragonTier,
    val refreshRateHz: Int,
    val displaySupportsHdr10: Boolean,
    val avcDecoders: List<DecoderCandidate>,
    val hevcDecoders: List<DecoderCandidate>,
    val av1Decoders: List<DecoderCandidate>
) {
    // Require genuine 1080p60+ hardware decode capability before negotiating HEVC/AV1
    // so older/budget SoCs (Helio, UNISOC, legacy Exynos/Kirin) cleanly use rock-solid H.264.
    val hwSupportsHevc: Boolean
        get() = hevcDecoders.any { it.isHardware && it.maxWidth >= 1920 && it.maxHeight >= 1080 && it.maxFps >= 55 }

    val hwSupportsAv1: Boolean
        get() = av1Decoders.any { it.isHardware && it.maxWidth >= 1920 && it.maxHeight >= 1080 && it.maxFps >= 55 }

    val hwSupportsHevc10Bit: Boolean
        get() = hevcDecoders.any {
            it.isHardware && it.supports10Bit && it.maxWidth >= 1920 && it.maxHeight >= 1080 && it.maxFps >= 55
        }

    val hwSupportsAv110Bit: Boolean
        get() = av1Decoders.any {
            it.isHardware && it.supports10Bit && it.maxWidth >= 1920 && it.maxHeight >= 1080 && it.maxFps >= 55
        }

    val swSupportsHevc: Boolean
        get() = hevcDecoders.any { !it.isHardware }

    val swSupportsAv1: Boolean
        get() = av1Decoders.any { !it.isHardware }

    /**
     * Select best decoder candidates in ranked fallback order for a given MIME type and user decoder preference.
     * `decoderPref`: "auto" | "hardware" | "software"
     */
    fun rankedDecoders(mimeType: String, decoderPref: String): List<DecoderCandidate> {
        val all = when (mimeType) {
            MediaFormat.MIMETYPE_VIDEO_HEVC -> hevcDecoders
            MediaFormat.MIMETYPE_VIDEO_AV1 -> av1Decoders
            else -> avcDecoders
        }
        return when (decoderPref) {
            "software" -> all.filter { !it.isHardware } + all.filter { it.isHardware }
            "hardware" -> all.filter { it.isHardware } + all.filter { !it.isHardware }
            else -> all // already sorted with hardware low-latency first, then hardware regular, then software
        }
    }

    /**
     * Apply chipset-aware, Android-API-aware MediaFormat parameters with 3-tier fallback safety:
     * - FULL_CHIPSET: Full vendor low-latency keys (live-probed on Android 12+ for EVERY vendor),
     *   tuned operating rate, Rec.709 direct display overlay metadata, and realtime priority.
     * - STANDARD_LOW_LATENCY: Official Android KEY_PRIORITY + KEY_LOW_LATENCY only.
     * - SAFE_COMPAT: Bare-minimum MediaFormat guaranteed to configure on any legacy/budget SoC or ROM.
     */
    fun configureMediaFormat(
        format: MediaFormat,
        candidate: DecoderCandidate,
        width: Int,
        height: Int,
        fps: Int,
        framePacing: Boolean,
        tier: FormatConfigTier = FormatConfigTier.FULL_CHIPSET,
        codecForVendorProbe: MediaCodec? = null,
        isHdr10: Boolean = false
    ) {
        if (candidate.supportsAdaptivePlayback) {
            format.setInteger(MediaFormat.KEY_MAX_WIDTH, maxOf(width, 1920).coerceAtMost(candidate.maxWidth))
            format.setInteger(MediaFormat.KEY_MAX_HEIGHT, maxOf(height, 1080).coerceAtMost(candidate.maxHeight))
        }

        if (tier == FormatConfigTier.SAFE_COMPAT) return

        // Reserve generous compressed input buffer capacity (4..12 MB) so high-bitrate IDR keyframes
        // never exceed MediaCodec's default input buffer size and trigger an infinite DR_NEED_IDR black screen.
        val maxInputBytes = (width * height * 2).coerceIn(4 * 1024 * 1024, 12 * 1024 * 1024)
        format.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, maxInputBytes)

        // Realtime priority (API 23+)
        format.setInteger(MediaFormat.KEY_PRIORITY, 0)

        // Official Android 11+ (API 30) Low Latency flag
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R &&
            (candidate.supportsLowLatencyFeature || candidate.isDedicatedLowLatency)
        ) {
            format.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
        }

        // Match stream_bridge.rs colorspace/transfer: BT.2020 ST.2084 PQ when HDR10, BT.709 SDR otherwise
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            if (isHdr10) {
                format.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT2020)
                format.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_FULL)
                format.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_ST2084)
            } else {
                format.setInteger(MediaFormat.KEY_COLOR_STANDARD, MediaFormat.COLOR_STANDARD_BT709)
                format.setInteger(MediaFormat.KEY_COLOR_RANGE, MediaFormat.COLOR_RANGE_FULL)
                format.setInteger(MediaFormat.KEY_COLOR_TRANSFER, MediaFormat.COLOR_TRANSFER_SDR_VIDEO)
            }
        }

        if (tier == FormatConfigTier.STANDARD_LOW_LATENCY) return

        // Chipset-safe operating rate hint capped strictly to hardware maxFps
        if (candidate.isHardware) {
            val cap = candidate.maxFps.coerceIn(60, 240)
            val targetOpRate: Int? = when (vendor) {
                SocVendor.QUALCOMM_SNAPDRAGON -> when (snapdragonTier) {
                    SnapdragonTier.FLAGSHIP -> if (framePacing) maxOf(fps * 2, 120) else 240
                    SnapdragonTier.MIDRANGE -> maxOf(fps * 2, 120)
                    else -> if (!framePacing) maxOf(fps, 60) else null
                }
                SocVendor.MEDIATEK_DIMENSITY -> {
                    if (isFlagshipTier) maxOf(fps * 2, 120) else if (!framePacing) maxOf(fps, 60) else null
                }
                SocVendor.SAMSUNG_EXYNOS, SocVendor.GOOGLE_TENSOR, SocVendor.NVIDIA_TEGRA -> {
                    if (isFlagshipTier || !framePacing) maxOf(fps * 2, 120) else null
                }
                SocVendor.HISILICON_KIRIN, SocVendor.ROCKCHIP, SocVendor.AMLOGIC, SocVendor.X86_PC -> {
                    if (!framePacing && Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) maxOf(fps, 60) else null
                }
                // Budget / legacy SoCs (Helio, UNISOC, Allwinner, Generic): skip aggressive op-rate
                // to avoid ERROR_UNSUPPORTED on older OMX/C2 HALs.
                else -> null
            }
            if (targetOpRate != null) {
                format.setInteger(MediaFormat.KEY_OPERATING_RATE, targetOpRate.coerceAtMost(cap))
            }
        }

        if (!candidate.isHardware) return

        // Probe exact supported vendor parameters on Android 12+ for ALL chipsets so we NEVER pass
        // unsupported keys that would trigger configure() rejection on any OEM/SoC!
        val probedParams: Set<String>? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && codecForVendorProbe != null) {
            try {
                codecForVendorProbe.supportedVendorParameters.toHashSet()
            } catch (_: Throwable) {
                null
            }
        } else {
            null
        }

        if (probedParams != null) {
            applyProbedVendorKeys(format, probedParams)
        } else {
            applyLegacyVendorKeys(format)
        }
    }

    private fun applyProbedVendorKeys(format: MediaFormat, params: Set<String>) {
        when (vendor) {
            SocVendor.QUALCOMM_SNAPDRAGON -> {
                if (params.any { it.contains("qti-ext-dec-low-latency") }) {
                    format.setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
                }
                if (params.any { it.contains("qti-ext-dec-picture-order") }) {
                    format.setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
                }
                if (params.any { it.contains("qti-ext-dec-forceFilmMode") }) {
                    format.setInteger("vendor.qti-ext-dec-forceFilmMode.value", 0)
                }
            }
            SocVendor.MEDIATEK_DIMENSITY, SocVendor.MEDIATEK_HELIO -> {
                if (params.any { it.contains("mtk.ext.vdec.low-latency") }) {
                    format.setInteger("vendor.mtk.ext.vdec.low-latency", 1)
                }
                if (params.any { it.contains("vdec-lowlatency") }) {
                    format.setInteger("vdec-lowlatency", 1)
                }
                if (params.any { it.contains("vendor.low-latency") }) {
                    format.setInteger("vendor.low-latency.enable", 1)
                }
            }
            SocVendor.SAMSUNG_EXYNOS, SocVendor.GOOGLE_TENSOR -> {
                if (params.any { it.contains("rtc-ext-dec-low-latency") }) {
                    format.setInteger("vendor.rtc-ext-dec-low-latency.enable", 1)
                }
                if (params.any { it.contains("vendor.low-latency") }) {
                    format.setInteger("vendor.low-latency.enable", 1)
                }
            }
            SocVendor.HISILICON_KIRIN -> {
                if (params.any { it.contains("hisi-ext-low-latency-video-dec") }) {
                    format.setInteger("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1)
                }
                if (params.any { it.contains("vendor.low-latency") }) {
                    format.setInteger("vendor.low-latency.enable", 1)
                }
            }
            else -> {
                // UNISOC, Rockchip, Amlogic, Allwinner, Tegra, x86, Generic: apply standard vendor key only if explicitly advertised
                if (params.any { it.contains("vendor.low-latency") }) {
                    format.setInteger("vendor.low-latency.enable", 1)
                }
            }
        }
    }

    private fun applyLegacyVendorKeys(format: MediaFormat) {
        when (vendor) {
            SocVendor.QUALCOMM_SNAPDRAGON -> {
                format.setInteger("vendor.qti-ext-dec-low-latency.enable", 1)
                format.setInteger("vendor.qti-ext-dec-picture-order.enable", 1)
            }
            SocVendor.MEDIATEK_DIMENSITY, SocVendor.MEDIATEK_HELIO -> {
                format.setInteger("vendor.mtk.ext.vdec.low-latency", 1)
                format.setInteger("vdec-lowlatency", 1)
            }
            SocVendor.SAMSUNG_EXYNOS, SocVendor.GOOGLE_TENSOR -> {
                format.setInteger("vendor.rtc-ext-dec-low-latency.enable", 1)
                format.setInteger("vendor.low-latency.enable", 1)
            }
            SocVendor.HISILICON_KIRIN -> {
                format.setInteger("vendor.hisi-ext-low-latency-video-dec.video-scene-for-low-latency-req", 1)
            }
            SocVendor.AMLOGIC, SocVendor.ROCKCHIP -> {
                format.setInteger("vendor.low-latency.enable", 1)
            }
            else -> {}
        }
    }
}

object HardwareDetector {
    @Volatile
    private var cached: DeviceHardwareProfile? = null

    fun detect(context: Context): DeviceHardwareProfile {
        cached?.let { return it }
        val profile = probeNow(context.applicationContext)
        cached = profile
        return profile
    }

    private fun readSysProp(key: String): String {
        return try {
            val cls = Class.forName("android.os.SystemProperties")
            val get = cls.getMethod("get", String::class.java, String::class.java)
            (get.invoke(null, key, "") as? String)?.trim().orEmpty()
        } catch (_: Exception) {
            ""
        }
    }

    private fun probeNow(context: Context): DeviceHardwareProfile {
        val socModel = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            Build.SOC_MODEL.orEmpty()
        } else {
            ""
        }
        val socMfg = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            Build.SOC_MANUFACTURER.orEmpty()
        } else {
            ""
        }
        val boardPlatform = readSysProp("ro.board.platform")
        val hardware = Build.HARDWARE.orEmpty()
        val combined = "$socMfg $socModel $boardPlatform $hardware ${Build.BOARD}".lowercase()

        val vendor = classifyVendor(combined)
        val snapdragonTier = classifySnapdragonTier(vendor, combined)
        val isFlagship = classifyFlagship(vendor, snapdragonTier, combined)
        val refreshHz = DisplayRefreshController.queryPeakRefreshHz(context)
        val displayHdr10 = queryDisplayHdr10(context)

        val codecList = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
        val avc = probeMime(codecList, MediaFormat.MIMETYPE_VIDEO_AVC, vendor)
        val hevc = probeMime(codecList, MediaFormat.MIMETYPE_VIDEO_HEVC, vendor)
        val av1 = probeMime(codecList, MediaFormat.MIMETYPE_VIDEO_AV1, vendor)

        return DeviceHardwareProfile(
            vendor = vendor,
            isFlagshipTier = isFlagship,
            snapdragonTier = snapdragonTier,
            refreshRateHz = refreshHz,
            displaySupportsHdr10 = displayHdr10,
            avcDecoders = avc,
            hevcDecoders = hevc,
            av1Decoders = av1
        )
    }

    @Suppress("DEPRECATION")
    private fun queryDisplayHdr10(context: Context): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.N) return false
        return try {
            val dm = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager ?: return false
            val display = dm.getDisplay(Display.DEFAULT_DISPLAY) ?: return false
            val caps = display.hdrCapabilities ?: return false
            val types = caps.supportedHdrTypes ?: return false
            types.any {
                it == Display.HdrCapabilities.HDR_TYPE_HDR10 ||
                    (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                        it == Display.HdrCapabilities.HDR_TYPE_HDR10_PLUS)
            }
        } catch (_: Throwable) {
            false
        }
    }

    private fun classifyVendor(s: String): SocVendor {
        return when {
            s.contains("qti") || s.contains("qcom") || s.contains("qualcomm") ||
                Regex("\\b((sm|sdm|msm|apq|qcs)\\d+|(canoe|kalama|pineapple|lanai|cliffs|pakala|sun|taro|cape|lahaina|kona|waipio)\\b)").containsMatchIn(s) ->
                SocVendor.QUALCOMM_SNAPDRAGON

            s.contains("mediatek") || s.contains("mtk") || Regex("\\bmt[68]\\d{3}").containsMatchIn(s) -> {
                if (Regex("mt6[89]\\d{2}|mt8[179]\\d{2}").containsMatchIn(s) || s.contains("dimensity")) {
                    SocVendor.MEDIATEK_DIMENSITY
                } else {
                    SocVendor.MEDIATEK_HELIO
                }
            }

            s.contains("tensor") || s.contains("gs101") || s.contains("gs201") ||
                s.contains("zuma") || s.contains("laguna") || s.contains("malibu") ||
                s.contains("whitechapel") ->
                SocVendor.GOOGLE_TENSOR

            s.contains("exynos") || s.contains("s5e") || (s.contains("universal") && s.contains("samsung")) ->
                SocVendor.SAMSUNG_EXYNOS

            s.contains("kirin") || s.contains("hi3") || s.contains("hi6") || s.contains("hisilicon") ->
                SocVendor.HISILICON_KIRIN

            s.contains("unisoc") || s.contains("sprd") || s.contains("spreadtrum") ||
                Regex("\\b(ums9|ud71|sc98)").containsMatchIn(s) ->
                SocVendor.UNISOC_SPREADTRUM

            s.contains("tegra") || s.contains("nvidia") ->
                SocVendor.NVIDIA_TEGRA

            s.contains("rk3") || s.contains("rockchip") -> SocVendor.ROCKCHIP
            s.contains("amlogic") || s.contains("meson") || s.contains("g12") || s.contains("sc2") ->
                SocVendor.AMLOGIC
            s.contains("allwinner") || s.contains("sun50i") || s.contains("sun55i") ->
                SocVendor.ALLWINNER

            Build.SUPPORTED_ABIS.firstOrNull()?.startsWith("x86") == true -> SocVendor.X86_PC
            else -> SocVendor.GENERIC
        }
    }

    private fun classifySnapdragonTier(vendor: SocVendor, s: String): SnapdragonTier {
        if (vendor != SocVendor.QUALCOMM_SNAPDRAGON) return SnapdragonTier.NONE
        return when {
            Regex("\\b(sm8[2-9]\\d{2}|sm7475|sm7675|qcs8550|canoe|sun|pakala|pineapple|lanai|cliffs|kalama|taro|cape|waipio|lahaina|kona)\\b")
                .containsMatchIn(s) -> SnapdragonTier.FLAGSHIP
            Regex("\\b(sm[67]\\d{3}|sdm[67]\\d{2})\\b").containsMatchIn(s) -> SnapdragonTier.MIDRANGE
            else -> SnapdragonTier.LEGACY
        }
    }

    private fun classifyFlagship(vendor: SocVendor, snapTier: SnapdragonTier, s: String): Boolean {
        return when (vendor) {
            SocVendor.QUALCOMM_SNAPDRAGON -> snapTier == SnapdragonTier.FLAGSHIP
            SocVendor.MEDIATEK_DIMENSITY ->
                Regex("mt69\\d{2}|mt689[3579]|mt8[79]\\d{2}").containsMatchIn(s)
            SocVendor.SAMSUNG_EXYNOS ->
                Regex("s5e99[2-6]\\d|2100|2200|2400|2500|2600").containsMatchIn(s)
            SocVendor.GOOGLE_TENSOR, SocVendor.NVIDIA_TEGRA -> true
            SocVendor.HISILICON_KIRIN -> Regex("9000|9010|9020|990|980").containsMatchIn(s)
            else -> s.contains("xring")
        }
    }

    private fun probeMime(
        codecList: Array<MediaCodecInfo>,
        mimeType: String,
        vendor: SocVendor
    ): List<DecoderCandidate> {
        val out = mutableListOf<DecoderCandidate>()
        for (info in codecList) {
            if (info.isEncoder) continue
            val name = info.name
            val lower = name.lowercase()
            // Never pick DRM secure decoders for clear/decrypted Moonlight bitstreams
            if (lower.endsWith(".secure") || lower.contains(".secure.")) continue
            if (!info.supportedTypes.any { it.equals(mimeType, ignoreCase = true) }) continue

            val caps = try {
                info.getCapabilitiesForType(mimeType)
            } catch (_: Exception) {
                continue
            }
            val vcaps = caps.videoCapabilities ?: continue

            val isSw = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                info.isSoftwareOnly || !info.isHardwareAccelerated
            } else {
                lower.startsWith("omx.google.") || lower.startsWith("c2.android.") || lower.contains(".sw.")
            }
            val isHw = !isSw
            val isDedicatedLowLatency = lower.contains("lowlatency") || lower.contains("low_latency")
            val supportsLowLatency = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_LowLatency)
            } else {
                false
            }
            val supportsAdaptive =
                caps.isFeatureSupported(MediaCodecInfo.CodecCapabilities.FEATURE_AdaptivePlayback)
            val supports10Bit = when (mimeType) {
                MediaFormat.MIMETYPE_VIDEO_HEVC -> caps.profileLevels.any {
                    it.profile == MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10 ||
                        it.profile == MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10 ||
                        (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                            it.profile == MediaCodecInfo.CodecProfileLevel.HEVCProfileMain10HDR10Plus)
                }
                MediaFormat.MIMETYPE_VIDEO_AV1 -> Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q &&
                    caps.profileLevels.any {
                        it.profile == MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10 ||
                            it.profile == MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10 ||
                            it.profile == MediaCodecInfo.CodecProfileLevel.AV1ProfileMain10HDR10Plus
                    }
                else -> false
            }

            val maxW = vcaps.supportedWidths.upper
            val maxH = vcaps.supportedHeights.upper
            val maxFps = try {
                vcaps.getSupportedFrameRatesFor(1920.coerceAtMost(maxW), 1080.coerceAtMost(maxH)).upper.toInt()
            } catch (_: Exception) {
                60
            }

            var score = 0
            if (isHw) score += 1000
            if (isDedicatedLowLatency) score += 400
            if (supportsLowLatency) score += 250
            if (supportsAdaptive) score += 50
            if (lower.startsWith("c2.")) score += 80 // Prefer modern Codec2 HAL over legacy OMX

            // Boost native vendor HAL decoder matching this SoC
            when (vendor) {
                SocVendor.QUALCOMM_SNAPDRAGON -> {
                    if (lower.startsWith("c2.qti.")) score += 260
                    else if (lower.contains(".qti.") || lower.contains(".qcom.")) score += 200
                    if (lower.startsWith("c2.qti.") && isDedicatedLowLatency) score += 120
                }
                SocVendor.MEDIATEK_DIMENSITY, SocVendor.MEDIATEK_HELIO -> {
                    if (lower.startsWith("c2.mtk.")) score += 240
                    else if (lower.contains(".mtk.")) score += 180
                }
                SocVendor.SAMSUNG_EXYNOS -> {
                    if (lower.startsWith("c2.exynos.") || lower.startsWith("c2.sec.")) score += 240
                    else if (lower.contains(".exynos.") || lower.contains(".sec.")) score += 180
                }
                SocVendor.GOOGLE_TENSOR -> {
                    if (lower.startsWith("c2.bigocean.") || lower.contains(".exynos.") || lower.contains(".google.") || lower.contains(".coda.")) score += 220
                }
                SocVendor.HISILICON_KIRIN -> {
                    if (lower.startsWith("c2.hisi.")) score += 240
                    else if (lower.contains(".hisi.")) score += 180
                }
                SocVendor.UNISOC_SPREADTRUM -> {
                    if (lower.contains(".unisoc.") || lower.contains(".sprd.")) score += 200
                }
                SocVendor.NVIDIA_TEGRA -> {
                    if (lower.contains(".nvidia.")) score += 240
                }
                SocVendor.ROCKCHIP -> {
                    if (lower.contains(".rk.")) score += 220
                }
                SocVendor.AMLOGIC -> {
                    if (lower.contains(".amlogic.")) score += 220
                }
                SocVendor.ALLWINNER -> {
                    if (lower.contains(".allwinner.")) score += 180
                }
                SocVendor.X86_PC -> {
                    if (lower.contains(".intel.") || lower.contains(".vda.")) score += 200
                }
                else -> {}
            }

            // Software AV1: prefer dav1d over older libaom
            if (!isHw && lower.contains("dav1d")) score += 60
            if (maxW >= 3840) score += 30
            if (maxFps >= 120) score += 40

            out.add(
                DecoderCandidate(
                    name = name,
                    mimeType = mimeType,
                    isHardware = isHw,
                    isDedicatedLowLatency = isDedicatedLowLatency,
                    supportsLowLatencyFeature = supportsLowLatency,
                    supportsAdaptivePlayback = supportsAdaptive,
                    supports10Bit = supports10Bit,
                    maxWidth = maxW,
                    maxHeight = maxH,
                    maxFps = maxFps,
                    score = score
                )
            )
        }
        return out.sortedByDescending { it.score }
    }
}
