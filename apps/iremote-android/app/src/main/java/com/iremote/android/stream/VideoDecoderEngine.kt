package com.iremote.android.stream

import android.content.Context
import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.os.PerformanceHintManager
import android.os.Process
import android.view.Surface
import com.iremote.android.core.DeviceHardwareProfile
import com.iremote.android.core.FormatConfigTier
import com.iremote.android.core.NativeCore
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

data class HudTelemetry(
    val width: Int = 1920,
    val height: Int = 1080,
    val hostHz: Int = 60,
    val renderFps: Int = 0,
    val codecLabel: String = "H.264",
    val bitrateMbps: Float = 0f,
    val rttMs: Int = 0,
    val decodeMs: Float = 0f,
    val poorNet: Boolean = false
)

/**
 * Zero-Copy Android MediaCodec Video Decoder Engine tuned for Snapdragon & high-refresh panels:
 * - Chipset-aware decoder ranking + live Qualcomm C2 supportedVendorParameters probing
 * - Android ADPF PerformanceHintManager session (API 31+) keeping Kryo/WALT cores responsive
 * - Zero-allocation PTS timestamp ring buffer (eliminates per-frame GC pauses at 120Hz)
 * - Low-latency burst catch-up drain when framePacing=false; adaptive VSync pacing when framePacing=true
 */
class VideoDecoderEngine(
    private val context: Context,
    private val hardwareProfile: DeviceHardwareProfile,
    private val decoderPref: String,
    @Volatile private var framePacing: Boolean,
    private val onTelemetry: (HudTelemetry) -> Unit,
    private val onDecoderFatalError: ((String) -> Unit)? = null
) {
    @Volatile
    private var surface: Surface? = null

    @Volatile
    private var activeSurface: Surface? = null

    @Volatile
    private var codec: MediaCodec? = null

    @Volatile
    private var displayRefreshHz: Float = hardwareProfile.refreshRateHz.toFloat().coerceIn(60f, 240f)

    private var outputThread: Thread? = null
    private val running = AtomicBoolean(false)
    private val codecLock = Any()

    private var hasSetup = false
    private var lastVideoFormat = -1
    @Volatile
    private var awaitingFirstIdr = true
    @Volatile
    private var streamWidth = 1920
    @Volatile
    private var streamHeight = 1080
    private var streamFps = 60
    private var codecLabel = "H.264"

    // Zero-allocation 64-slot ring buffer mapping presentationTimeUs -> enqueue System.nanoTime()
    private val ptsRingMask = 63
    private val ptsKeys = LongArray(64) { Long.MIN_VALUE }
    private val ptsEnqNs = LongArray(64)
    private val ptsWriteIdx = AtomicInteger(0)

    // ADPF PerformanceHintManager session (Android 12+ / API 31+) for Snapdragon WALT/EAS scheduling
    @Volatile
    private var hintSession: PerformanceHintManager.Session? = null
    @Volatile
    private var submitTid = -1
    @Volatile
    private var drainTid = -1

    // Adaptive frame-pacing clock state (drain thread only)
    private var nextPresentNs = 0L

    // Telemetry accumulators (guarded by statLock)
    private val statLock = Any()
    private var windowStartNs = 0L
    private var bytesAcc = 0L
    private var renderedFramesAcc = 0
    private var decodeUsAcc = 0L
    private var decodeCntAcc = 0
    @Volatile
    private var latestRttMs = 0
    @Volatile
    private var poorNetFlag = false

    fun attachSurface(newSurface: Surface?) {
        val valid = newSurface != null && newSurface.isValid
        if (!valid) {
            // Stop submitFrame fast-path before acquiring codecLock so surfaceDestroyed detaches immediately
            running.set(false)
        }
        var shouldRequestIdr = false
        var fatalSetupErr = false
        synchronized(codecLock) {
            surface = if (valid) newSurface else null
            if (!valid) {
                // Must release MediaCodec BEFORE surfaceDestroyed() returns so SurfaceFlinger
                // never abandons a live Surface underneath Qualcomm C2 / MediaTek / Exynos codecs.
                if (codec != null) {
                    releaseLocked()
                }
                return
            }

            val target = newSurface!!
            val mc = codec
            if (mc != null) {
                if (activeSurface !== target) {
                    try {
                        mc.setOutputSurface(target)
                        activeSurface = target
                        awaitingFirstIdr = true
                        shouldRequestIdr = true
                    } catch (_: Throwable) {
                        if (hasSetup && lastVideoFormat != -1) {
                            if (setupLocked(lastVideoFormat, streamWidth, streamHeight, streamFps) == 0) {
                                shouldRequestIdr = true
                            } else {
                                fatalSetupErr = true
                            }
                        }
                    }
                }
            } else if (hasSetup && lastVideoFormat != -1) {
                if (setupLocked(lastVideoFormat, streamWidth, streamHeight, streamFps) == 0) {
                    shouldRequestIdr = true
                } else {
                    fatalSetupErr = true
                }
            }
        }
        if (fatalSetupErr) {
            onDecoderFatalError?.invoke("Video decoder initialization failed")
        } else if (shouldRequestIdr) {
            NativeCore.nRequestIdr()
        }
    }

    fun updateDisplayRefreshHz(hz: Float) {
        displayRefreshHz = hz.coerceIn(30f, 240f)
    }

    fun setFramePacing(enabled: Boolean) {
        framePacing = enabled
        nextPresentNs = 0L
    }

    fun setPoorNet(poor: Boolean) {
        poorNetFlag = poor
    }

    fun setup(videoFormat: Int, width: Int, height: Int, redrawRate: Int): Int {
        synchronized(codecLock) {
            lastVideoFormat = videoFormat
            streamWidth = width.coerceAtLeast(320)
            streamHeight = height.coerceAtLeast(240)
            streamFps = redrawRate.coerceIn(30, 240)
            hasSetup = true
            return setupLocked(videoFormat, streamWidth, streamHeight, streamFps)
        }
    }

    private fun setupLocked(videoFormat: Int, width: Int, height: Int, redrawRate: Int): Int {
        streamWidth = width.coerceAtLeast(320)
        streamHeight = height.coerceAtLeast(240)
        streamFps = redrawRate.coerceIn(30, 240)

        val isHdr10 = (videoFormat and NativeCore.VIDEO_FORMAT_MASK_10BIT) != 0
        val mime = when {
            (videoFormat and NativeCore.VIDEO_FORMAT_MASK_AV1) != 0 -> {
                codecLabel = if (isHdr10) "AV1 HDR" else "AV1"
                MediaFormat.MIMETYPE_VIDEO_AV1
            }
            (videoFormat and NativeCore.VIDEO_FORMAT_MASK_H265) != 0 -> {
                codecLabel = if (isHdr10) "HEVC HDR" else "HEVC"
                MediaFormat.MIMETYPE_VIDEO_HEVC
            }
            else -> {
                codecLabel = "H.264"
                MediaFormat.MIMETYPE_VIDEO_AVC
            }
        }

        val ranked = hardwareProfile.rankedDecoders(mime, decoderPref)
        val candidates = if (isHdr10) {
            ranked.filter { it.supports10Bit } + ranked.filter { !it.supports10Bit }
        } else {
            ranked
        }
        if (candidates.isEmpty()) return -1

        val targetSurface = surface
        if (targetSurface == null || !targetSurface.isValid) {
            return 0
        }

        val tiers = listOf(
            FormatConfigTier.FULL_CHIPSET,
            FormatConfigTier.STANDARD_LOW_LATENCY,
            FormatConfigTier.SAFE_COMPAT
        )

        releaseLocked()
        for (cand in candidates) {
            // 3-tier universal fallback across ALL SoCs (Snapdragon, Dimensity/Helio, Exynos, Tensor, Kirin, UNISOC, etc.)
            for (tier in tiers) {
                var mc: MediaCodec? = null
                try {
                    mc = MediaCodec.createByCodecName(cand.name)
                    val fmt = MediaFormat.createVideoFormat(mime, streamWidth, streamHeight)
                    hardwareProfile.configureMediaFormat(
                        format = fmt,
                        candidate = cand,
                        width = streamWidth,
                        height = streamHeight,
                        fps = streamFps,
                        framePacing = framePacing,
                        tier = tier,
                        codecForVendorProbe = mc,
                        isHdr10 = isHdr10
                    )
                    mc.configure(fmt, targetSurface, null, 0)
                    mc.start()
                    codec = mc
                    activeSurface = targetSurface
                    awaitingFirstIdr = true
                    nextPresentNs = 0L
                    submitTid = -1
                    drainTid = -1
                    running.set(true)
                    windowStartNs = System.nanoTime()
                    startOutputDrainThread(mc)
                    return 0
                } catch (_: Throwable) {
                    try { mc?.release() } catch (_: Throwable) {}
                }
            }
        }
        return -1
    }

    fun submitFrame(
        directBuf: ByteBuffer,
        length: Int,
        frameType: Int,
        ptsUs: Long,
        rttMs: Int
    ): Int {
        if (!running.get() || length <= 0) return NativeCore.DR_OK
        latestRttMs = rttMs

        // Capture native video receive thread TID once so ADPF keeps both receive & drain threads boosted
        if (submitTid == -1) {
            submitTid = Process.myTid()
            try {
                Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
            } catch (_: Throwable) {}
            maybeUpdateAdpfThreads()
        }

        synchronized(statLock) {
            bytesAcc += length.toLong()
        }

        synchronized(codecLock) {
            if (!running.get()) return NativeCore.DR_OK
            val mc = codec ?: return NativeCore.DR_OK
            val isIdr = frameType == NativeCore.FRAME_TYPE_IDR
            if (awaitingFirstIdr && !isIdr) {
                return NativeCore.DR_NEED_IDR
            }
            val baseFlags = if (isIdr) MediaCodec.BUFFER_FLAG_KEY_FRAME else 0
            val timeoutUs = if (isIdr) 25_000L else 8_000L
            return try {
                val firstIdx = mc.dequeueInputBuffer(timeoutUs)
                if (firstIdx < 0) {
                    return if (isIdr) NativeCore.DR_NEED_IDR else NativeCore.DR_OK
                }
                val firstBuf = mc.getInputBuffer(firstIdx)
                if (firstBuf == null) {
                    mc.queueInputBuffer(firstIdx, 0, 0, ptsUs, 0)
                    return NativeCore.DR_NEED_IDR
                }
                firstBuf.clear()
                if (firstBuf.remaining() >= length) {
                    directBuf.limit(length)
                    directBuf.position(0)
                    firstBuf.put(directBuf)
                    recordEnqueueTime(ptsUs, System.nanoTime())
                    mc.queueInputBuffer(firstIdx, 0, length, ptsUs, baseFlags)
                    if (isIdr) awaitingFirstIdr = false
                    return NativeCore.DR_OK
                }

                // Fallback when an OEM HAL ignores KEY_MAX_INPUT_SIZE: stream oversized IDR frame via
                // API 26+ BUFFER_FLAG_PARTIAL_FRAME instead of dropping into an infinite DR_NEED_IDR loop.
                var offset = 0
                var curIdx = firstIdx
                var curBuf: ByteBuffer = firstBuf
                while (offset < length) {
                    val chunk = minOf(curBuf.remaining(), length - offset)
                    if (chunk <= 0) {
                        mc.queueInputBuffer(curIdx, 0, 0, ptsUs, 0)
                        return NativeCore.DR_NEED_IDR
                    }
                    directBuf.limit(offset + chunk)
                    directBuf.position(offset)
                    curBuf.put(directBuf)
                    offset += chunk
                    val isLast = offset >= length
                    val flags = if (isLast) baseFlags else (baseFlags or MediaCodec.BUFFER_FLAG_PARTIAL_FRAME)
                    if (isLast) {
                        recordEnqueueTime(ptsUs, System.nanoTime())
                    }
                    mc.queueInputBuffer(curIdx, 0, chunk, ptsUs, flags)
                    if (!isLast) {
                        if (!running.get()) return NativeCore.DR_OK
                        val nextIdx = mc.dequeueInputBuffer(25_000L)
                        if (nextIdx < 0) return NativeCore.DR_NEED_IDR
                        val nextBuf = mc.getInputBuffer(nextIdx)
                        if (nextBuf == null) {
                            mc.queueInputBuffer(nextIdx, 0, 0, ptsUs, 0)
                            return NativeCore.DR_NEED_IDR
                        }
                        nextBuf.clear()
                        curIdx = nextIdx
                        curBuf = nextBuf
                    }
                }
                if (isIdr) awaitingFirstIdr = false
                NativeCore.DR_OK
            } catch (_: Throwable) {
                NativeCore.DR_NEED_IDR
            }
        }
    }

    private fun recordEnqueueTime(ptsUs: Long, nowNs: Long) {
        val slot = ptsWriteIdx.getAndIncrement() and ptsRingMask
        ptsKeys[slot] = ptsUs
        ptsEnqNs[slot] = nowNs
    }

    private fun lookupEnqueueTime(ptsUs: Long): Long {
        val head = ptsWriteIdx.get()
        for (i in 1..64) {
            val slot = (head - i) and ptsRingMask
            if (ptsKeys[slot] == ptsUs) {
                ptsKeys[slot] = Long.MIN_VALUE
                return ptsEnqNs[slot]
            }
        }
        return 0L
    }

    private fun startOutputDrainThread(mc: MediaCodec) {
        val t = Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_DISPLAY)
            drainTid = Process.myTid()
            initAdpfSession()

            val info = MediaCodec.BufferInfo()
            val peekInfo = MediaCodec.BufferInfo()
            while (running.get()) {
                try {
                    val outIdx = mc.dequeueOutputBuffer(info, 10_000)
                    if (outIdx >= 0) {
                        val workStartNs = System.nanoTime()
                        var renderIdx = outIdx
                        var renderPts = info.presentationTimeUs

                        // In ultra-low-latency mode (!framePacing), if another decoded frame is already
                        // waiting right behind this one due to a Wi-Fi burst, drop the stale buffer so
                        // latency never accumulates on Snapdragon's fast c2.qti output pipeline.
                        if (!framePacing) {
                            var skipped = 0
                            while (skipped < 3 && running.get()) {
                                val nextIdx = mc.dequeueOutputBuffer(peekInfo, 0)
                                if (nextIdx >= 0) {
                                    mc.releaseOutputBuffer(renderIdx, false)
                                    renderIdx = nextIdx
                                    renderPts = peekInfo.presentationTimeUs
                                    skipped++
                                } else {
                                    break
                                }
                            }
                        }

                        val nowNs = System.nanoTime()
                        val enqNs = lookupEnqueueTime(renderPts)
                        val decUs = if (enqNs > 0L && nowNs > enqNs) (nowNs - enqNs) / 1000L else 0L

                        if (framePacing) {
                            val presentNs = computePacedPresentTimeNs(nowNs)
                            mc.releaseOutputBuffer(renderIdx, presentNs)
                        } else {
                            // Immediate GPU SurfaceFlinger present (zero-copy!)
                            mc.releaseOutputBuffer(renderIdx, true)
                        }

                        val workDurNs = (System.nanoTime() - workStartNs).coerceAtLeast(250_000L)
                        reportAdpfWork(workDurNs)
                        recordRenderedFrame(nowNs, decUs)
                    } else if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                        val outFmt = mc.outputFormat
                        val hasCrop = outFmt.containsKey("crop-left") &&
                            outFmt.containsKey("crop-right") &&
                            outFmt.containsKey("crop-top") &&
                            outFmt.containsKey("crop-bottom")
                        if (hasCrop) {
                            val cw = outFmt.getInteger("crop-right") - outFmt.getInteger("crop-left") + 1
                            val ch = outFmt.getInteger("crop-bottom") - outFmt.getInteger("crop-top") + 1
                            if (cw > 0) streamWidth = cw
                            if (ch > 0) streamHeight = ch
                        } else {
                            if (outFmt.containsKey(MediaFormat.KEY_WIDTH)) {
                                streamWidth = outFmt.getInteger(MediaFormat.KEY_WIDTH)
                            }
                            if (outFmt.containsKey(MediaFormat.KEY_HEIGHT)) {
                                streamHeight = outFmt.getInteger(MediaFormat.KEY_HEIGHT)
                            }
                        }
                    }
                } catch (_: IllegalStateException) {
                    if (!running.get()) break
                    try { Thread.sleep(3) } catch (_: InterruptedException) { break }
                } catch (_: Throwable) {
                    if (!running.get()) break
                }
            }
            closeAdpfSession()
        }, "iRemote-VideoDrain")
        t.start()
        outputThread = t
    }

    /**
     * Smoothly aligns frame presentation timestamps to stream frame period & display refresh period
     * without introducing > 1 frame of extra latency.
     */
    private fun computePacedPresentTimeNs(nowNs: Long): Long {
        val framePeriodNs = 1_000_000_000L / streamFps.coerceIn(30, 240)
        val vsyncPeriodNs = (1_000_000_000.0 / displayRefreshHz.coerceIn(30f, 240f)).toLong()
        if (nextPresentNs == 0L || nowNs > nextPresentNs + framePeriodNs * 2L || nextPresentNs > nowNs + framePeriodNs * 2L) {
            nextPresentNs = nowNs + (vsyncPeriodNs / 2L)
        } else {
            nextPresentNs += framePeriodNs
            // Gently pull toward nowNs if clock drifts slightly ahead
            if (nextPresentNs < nowNs) {
                nextPresentNs = nowNs
            }
        }
        return nextPresentNs
    }

    private fun initAdpfSession() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        try {
            val mgr = context.getSystemService(Context.PERFORMANCE_HINT_SERVICE) as? PerformanceHintManager
                ?: return
            val tids = collectAdpfTids()
            if (tids.isEmpty()) return
            // Tight half-frame budget keeps Snapdragon WALT/EAS from downclocking decode threads onto slow cores
            val frameNs = 1_000_000_000L / streamFps.coerceIn(30, 240)
            val targetWorkNs = (frameNs / 2L).coerceIn(2_000_000L, 6_000_000L)
            hintSession = mgr.createHintSession(tids, targetWorkNs)
        } catch (_: Throwable) {
            hintSession = null
        }
    }

    private fun maybeUpdateAdpfThreads() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.UPSIDE_DOWN_CAKE) return
        val session = hintSession ?: return
        val tids = collectAdpfTids()
        if (tids.size >= 2) {
            try {
                session.setThreads(tids)
            } catch (_: Throwable) {}
        }
    }

    private fun collectAdpfTids(): IntArray {
        val d = drainTid
        val s = submitTid
        return when {
            d > 0 && s > 0 && d != s -> intArrayOf(d, s)
            d > 0 -> intArrayOf(d)
            s > 0 -> intArrayOf(s)
            else -> IntArray(0)
        }
    }

    private fun reportAdpfWork(workDurNs: Long) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        try {
            hintSession?.reportActualWorkDuration(workDurNs)
        } catch (_: Throwable) {}
    }

    private fun closeAdpfSession() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) return
        try {
            hintSession?.close()
        } catch (_: Throwable) {}
        hintSession = null
    }

    private fun recordRenderedFrame(nowNs: Long, decUs: Long) {
        var snapshot: HudTelemetry? = null
        synchronized(statLock) {
            renderedFramesAcc++
            if (decUs > 0) {
                decodeUsAcc += decUs
                decodeCntAcc++
            }
            if (windowStartNs == 0L) windowStartNs = nowNs
            val elapsedNs = nowNs - windowStartNs
            if (elapsedNs >= 1_000_000_000L) {
                val secs = elapsedNs / 1_000_000_000.0
                val fps = (renderedFramesAcc / secs).toInt()
                val mbps = ((bytesAcc * 8.0) / (secs * 1_000_000.0)).toFloat()
                val decMs = if (decodeCntAcc > 0) (decodeUsAcc.toFloat() / decodeCntAcc) / 1000f else 0f
                snapshot = HudTelemetry(
                    width = streamWidth,
                    height = streamHeight,
                    hostHz = streamFps,
                    renderFps = fps,
                    codecLabel = codecLabel,
                    bitrateMbps = mbps,
                    rttMs = latestRttMs,
                    decodeMs = decMs,
                    poorNet = poorNetFlag
                )
                windowStartNs = nowNs
                bytesAcc = 0L
                renderedFramesAcc = 0
                decodeUsAcc = 0L
                decodeCntAcc = 0
            }
        }
        snapshot?.let(onTelemetry)
    }

    fun cleanup() {
        running.set(false)
        synchronized(codecLock) {
            hasSetup = false
            lastVideoFormat = -1
            releaseLocked()
        }
    }

    private fun releaseLocked() {
        running.set(false)
        awaitingFirstIdr = true
        val t = outputThread
        outputThread = null
        val mc = codec
        codec = null
        activeSurface = null
        // Stop & join drain thread BEFORE mc.stop()/mc.release() so dequeueOutputBuffer never races release()
        try {
            t?.interrupt()
            t?.join(250)
        } catch (_: InterruptedException) {}
        try {
            mc?.stop()
        } catch (_: Throwable) {}
        if (t?.isAlive == true) {
            try {
                t.join(250)
            } catch (_: InterruptedException) {}
        }
        try {
            mc?.release()
        } catch (_: Throwable) {}
        closeAdpfSession()
        ptsKeys.fill(Long.MIN_VALUE)
        ptsEnqNs.fill(0L)
        ptsWriteIdx.set(0)
        nextPresentNs = 0L
        synchronized(statLock) {
            windowStartNs = 0L
            bytesAcc = 0L
            renderedFramesAcc = 0
            decodeUsAcc = 0L
            decodeCntAcc = 0
        }
    }
}
