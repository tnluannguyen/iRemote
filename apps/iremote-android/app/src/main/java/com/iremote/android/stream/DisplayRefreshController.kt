package com.iremote.android.stream

import android.app.Activity
import android.content.Context
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.view.Display
import android.view.Surface
import android.view.Window
import android.view.WindowManager
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Adaptive display refresh rate controller supporting 60Hz–240Hz & LTPO seamless displays
 * (e.g., Samsung Galaxy S24 Ultra 10–120Hz).
 *
 * - Queries full supported display modes & API 31+ alternativeRefreshRates (avoids LTPO idle-Hz pitfalls).
 * - Selects judder-free refresh rates matching stream FPS or clean integer multiples (e.g., 60fps -> 120Hz).
 * - Uses Surface.setFrameRate (API 30/31+) + Window preferredRefreshRate seamlessly without mode-switch flicker.
 */
class DisplayRefreshController(
    private val activity: Activity,
    private val onRefreshRateChanged: (Float) -> Unit
) {
    private val displayManager =
        activity.applicationContext.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager

    @Volatile
    var peakRefreshHz: Float = 60f
        private set

    private var lastStreamFps: Int = 60
    private var lastFramePacing: Boolean = false
    private var lastForcePeakHz: Boolean = false
    private var lastSurface: Surface? = null
    private var lastNotifiedHz: Float = 0f
    private var registered = false

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) {}
        override fun onDisplayRemoved(displayId: Int) {}
        override fun onDisplayChanged(displayId: Int) {
            val curId = currentDisplay()?.displayId ?: Display.DEFAULT_DISPLAY
            if (displayId == curId) {
                val prevPeak = peakRefreshHz
                refreshDisplayMetrics()
                val curSurface = lastSurface
                if (curSurface != null && curSurface.isValid && abs(peakRefreshHz - prevPeak) > 0.5f) {
                    applyForStream(curSurface, lastStreamFps, lastFramePacing, lastForcePeakHz)
                }
            }
        }
    }

    fun start() {
        refreshDisplayMetrics()
        if (!registered) {
            registered = true
            displayManager?.registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
        }
    }

    fun stop() {
        if (registered) {
            registered = false
            try {
                displayManager?.unregisterDisplayListener(displayListener)
            } catch (_: Throwable) {}
        }
        lastSurface = null
    }

    fun refreshDisplayMetrics() {
        val display = currentDisplay()
        val rates = querySupportedRefreshRates(display)
        peakRefreshHz = (rates.maxOrNull() ?: display?.refreshRate ?: 60f).coerceIn(60f, 240f)
        // Do not overwrite active stream targetHz with peakRefreshHz while a stream surface is bound;
        // onDisplayChanged will re-invoke applyForStream(...) to compute the exact stream targetHz.
        if (lastSurface == null && abs(peakRefreshHz - lastNotifiedHz) > 0.5f) {
            lastNotifiedHz = peakRefreshHz
            onRefreshRateChanged(peakRefreshHz)
        }
    }

    /**
     * Request highest seamless refresh rate for smooth borderless Compose UI navigation (MainActivity).
     */
    fun applyForUi(window: Window) {
        val display = currentDisplay()
        val rates = querySupportedRefreshRates(display)
        val peak = (rates.maxOrNull() ?: display?.refreshRate ?: 60f).coerceIn(60f, 240f)
        peakRefreshHz = peak
        applyWindowRefreshHint(window, display, peak)
    }

    /**
     * Adapt both Window and GPU Surface refresh rate to match incoming stream FPS cleanly.
     *
     * Strategy:
     * 1. Prefer the highest supported refresh rate that is a clean integer multiple (1x or 2x)
     *    of streamFps (e.g., 60fps -> 120Hz on 120Hz LTPO panels = zero judder + half VSync wait
     *    + full 240Hz touch sampling).
     * 2. If streamFps has a native exact panel rate (e.g., 80fps or 90fps) that doesn't divide
     *    peakRefreshHz cleanly, lock to that native rate to avoid cadence judder.
     * 3. Fallback to highest seamless refresh rate for lowest latency.
     */
    fun applyForStream(
        surface: Surface?,
        streamFps: Int,
        framePacing: Boolean,
        forcePeakHz: Boolean = false
    ) {
        lastSurface = surface
        lastStreamFps = streamFps.coerceIn(30, 240)
        lastFramePacing = framePacing
        lastForcePeakHz = forcePeakHz

        val display = currentDisplay()
        val rates = querySupportedRefreshRates(display)
        val targetHz = chooseOptimalDisplayHz(lastStreamFps, rates, framePacing, forcePeakHz)
        peakRefreshHz = (rates.maxOrNull() ?: targetHz).coerceIn(60f, 240f)

        applyWindowRefreshHint(activity.window, display, targetHz)
        applySurfaceFrameRate(surface, lastStreamFps, targetHz, framePacing, forcePeakHz)
        if (abs(targetHz - lastNotifiedHz) > 0.5f) {
            lastNotifiedHz = targetHz
            onRefreshRateChanged(targetHz)
        }
    }

    private fun chooseOptimalDisplayHz(
        streamFps: Int,
        supportedRates: List<Float>,
        framePacing: Boolean,
        forcePeakHz: Boolean
    ): Float {
        if (supportedRates.isEmpty()) return streamFps.toFloat().coerceIn(60f, 240f)
        val sortedDesc = supportedRates.filter { it >= 59f }.sortedDescending()
        if (sortedDesc.isEmpty()) return supportedRates.maxOrNull() ?: 60f

        // In Game Mode, always lock peak seamless refresh rate (e.g. 120Hz/144Hz on LTPO panels)
        // for minimum VSync wait and maximum touch-controller polling rate.
        if (forcePeakHz) return sortedDesc.first()

        val fpsF = streamFps.toFloat()

        // Prefer highest exact integer multiple (1x or 2x) >= streamFps for lowest VSync & touch latency
        val cleanMultiple = sortedDesc.firstOrNull { rate ->
            if (rate + 1.5f < fpsF) return@firstOrNull false
            val mult = (rate / fpsF).roundToInt().coerceIn(1, 4)
            abs(rate - fpsF * mult) <= 1.8f && (mult <= 2 || !framePacing)
        }
        if (cleanMultiple != null) return cleanMultiple

        // Next best: exact match within ±2Hz (e.g. 80Hz / 90Hz native panel modes)
        val exact = sortedDesc.minByOrNull { abs(it - fpsF) }
        if (exact != null && abs(exact - fpsF) <= 2.5f) return exact

        // Fallback: peak panel refresh rate so frames latch with minimum wait
        return sortedDesc.first()
    }

    private fun applyWindowRefreshHint(window: Window, display: Display?, targetHz: Float) {
        try {
            val lp = window.attributes
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                if (abs(lp.preferredRefreshRate - targetHz) > 0.5f) {
                    lp.preferredRefreshRate = targetHz
                    window.attributes = lp
                }
            } else if (display != null) {
                val curMode = display.mode
                val bestMode = display.supportedModes
                    .filter { it.physicalWidth == curMode.physicalWidth && it.physicalHeight == curMode.physicalHeight }
                    .minByOrNull { abs(it.refreshRate - targetHz) }
                if (bestMode != null && lp.preferredDisplayModeId != bestMode.modeId) {
                    lp.preferredDisplayModeId = bestMode.modeId
                    window.attributes = lp
                }
            }
        } catch (_: Throwable) {}
    }

    private fun applySurfaceFrameRate(
        surface: Surface?,
        streamFps: Int,
        targetDisplayHz: Float,
        framePacing: Boolean,
        forcePeakHz: Boolean
    ) {
        if (surface == null || !surface.isValid) return
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                // If forcePeakHz (Game Mode) or clean multiple (e.g. 120Hz for 60fps), request targetDisplayHz
                // with DEFAULT compatibility so LTPO panels stay locked at peak Hz without downclocking.
                val ratio = (targetDisplayHz / streamFps.toFloat()).roundToInt().coerceAtLeast(1)
                val isCleanMultiple = forcePeakHz || abs(targetDisplayHz - streamFps * ratio) <= 1.8f
                val rateToRequest = if (isCleanMultiple) targetDisplayHz else streamFps.toFloat()
                val compat = if (framePacing && !isCleanMultiple) {
                    Surface.FRAME_RATE_COMPATIBILITY_FIXED_SOURCE
                } else {
                    Surface.FRAME_RATE_COMPATIBILITY_DEFAULT
                }
                surface.setFrameRate(
                    rateToRequest,
                    compat,
                    Surface.CHANGE_FRAME_RATE_ONLY_IF_SEAMLESS
                )
            } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                surface.setFrameRate(
                    targetDisplayHz,
                    Surface.FRAME_RATE_COMPATIBILITY_DEFAULT
                )
            }
        } catch (_: Throwable) {}
    }

    @Suppress("DEPRECATION")
    private fun currentDisplay(): Display? {
        return try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                activity.display ?: displayManager?.getDisplay(Display.DEFAULT_DISPLAY)
            } else {
                activity.windowManager?.defaultDisplay
            }
        } catch (_: Throwable) {
            null
        }
    }

    companion object {
        @Suppress("DEPRECATION")
        fun queryPeakRefreshHz(context: Context): Int {
            return try {
                val dm = context.getSystemService(Context.DISPLAY_SERVICE) as? DisplayManager
                val display = dm?.getDisplay(Display.DEFAULT_DISPLAY)
                    ?: (context.getSystemService(Context.WINDOW_SERVICE) as? WindowManager)?.defaultDisplay
                val rates = querySupportedRefreshRates(display)
                val peak = rates.maxOrNull() ?: display?.refreshRate ?: 60f
                peak.roundToInt().coerceIn(60, 240)
            } catch (_: Throwable) {
                60
            }
        }

        fun querySupportedRefreshRates(display: Display?): List<Float> {
            if (display == null) return listOf(60f)
            return try {
                val curMode = display.mode
                val sameResModes = display.supportedModes.filter {
                    it.physicalWidth == curMode.physicalWidth && it.physicalHeight == curMode.physicalHeight
                }.ifEmpty { display.supportedModes.toList() }

                val out = LinkedHashSet<Float>()
                for (m in sameResModes) {
                    if (m.refreshRate >= 24f) out.add(m.refreshRate)
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                        for (alt in m.alternativeRefreshRates) {
                            if (alt >= 24f) out.add(alt)
                        }
                    }
                }
                if (out.isEmpty()) out.add(display.refreshRate.coerceIn(60f, 240f))
                out.sortedDescending()
            } catch (_: Throwable) {
                listOf(display.refreshRate.coerceIn(60f, 240f))
            }
        }
    }
}
