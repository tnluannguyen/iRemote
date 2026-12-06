package com.iremote.android.stream

import android.content.Context
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.view.Choreographer
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import com.iremote.android.core.NativeCore
import com.iremote.android.data.ClientPrefs
import kotlin.math.PI
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.hypot
import kotlin.math.roundToInt

/**
 * Light 1-Euro Filter used ONLY for Direct Touch ("Chạm") high-frequency digitizer jitter reduction
 * (never on Trackpad so Trackpad stops dead-on-pixel with zero sliding/coasting).
 */
private class OneEuroFilter(
    private val minCutoff: Float,
    private val beta: Float,
    private val dCutoff: Float = 1.0f
) {
    private var initialized = false
    private var prevX = 0f
    private var prevDx = 0f

    fun resetTo(x: Float) {
        initialized = true
        prevX = x
        prevDx = 0f
    }

    fun filter(x: Float, dtSec: Float): Float {
        if (!initialized) {
            initialized = true
            prevX = x
            prevDx = 0f
            return x
        }
        val dt = dtSec.coerceIn(0.002f, 0.05f)
        val dx = (x - prevX) / dt
        val aD = alpha(dCutoff, dt)
        val edX = prevDx + aD * (dx - prevDx)
        prevDx = edX

        val cutoff = minCutoff + beta * abs(edX)
        val a = alpha(cutoff, dt)
        val filtered = prevX + a * (x - prevX)
        prevX = filtered
        return filtered
    }

    private fun alpha(cutoff: Float, dt: Float): Float {
        val tau = 1f / (2f * PI.toFloat() * cutoff.coerceAtLeast(0.1f))
        return dt / (dt + tau)
    }
}

/**
 * Host-Synchronized Android Input Controller calibrated for 60Hz–240Hz panels & all Android SoCs:
 * - Samsung S-Pen / Active Stylus (native LiSendPenEvent with historical samples, pressure, tilt)
 * - Virtual Trackpad:
 *   * Direct 1:1 Host-to-Surface ratio (`streamWidth / surfaceWidth`, `streamHeight / surfaceHeight`)
 *   * Stationary 1-finger long-press (~380ms) & double-tap-hold -> Left Mouse Button hold/drag
 *   * Hold finger 1 + tap finger 2 -> Right Click (100% exclusive across all modes)
 *   * 1-finger tap (LMB), 3-finger tap (MMB), 2-finger smooth scroll (Desktop) / pinch wheel (Game Mode)
 * - Direct Touch ("Chạm"):
 *   * 100% Absolute Mouse (`nSendMousePosition` + `nSendMouseButton(LEFT)`) with 1-Euro micro-jitter
 *     smoothing in Desktop Mode & 0ms raw response in Game Mode (eliminates Windows WM_TOUCH long-press RMB!)
 *   * Stationary 1-finger long-press (~380ms) -> LMB hold + haptic tick; drag -> immediate LMB drag
 *   * Hold finger 1 + tap finger 2 -> Right Click (100% exclusive across all modes)
 * - Physical Mouse (Pointer Capture), Keyboard (Win32 VK + Vietnamese UTF-8 IME), and Gamepad
 */
class InputController(
    private val context: Context,
    @Volatile var prefs: ClientPrefs
) {
    private val density: Float = context.resources.displayMetrics.density.coerceAtLeast(1f)

    // Video surface geometry for exact 1:1 Host-to-Client visual coordinate sync
    @Volatile var surfaceWidth: Int = 1920
    @Volatile var surfaceHeight: Int = 1080
    @Volatile var streamWidth: Int = 1920
    @Volatile var streamHeight: Int = 1080
    @Volatile var displayRefreshHz: Float = 60f

    // Trackpad state (direct raw 1:1 host-synced sub-pixel tracking — zero trailing drift)
    private var tpLastX = 0f
    private var tpLastY = 0f
    private var tpRemX = 0f
    private var tpRemY = 0f
    private var tpActivePointerId = MotionEvent.INVALID_POINTER_ID

    private var downTimeMs = 0L
    private var totalMovedDp = 0f
    private var maxPointers = 0
    private var dragLocked = false
    private var lastTapUpMs = 0L

    // 1-finger hold + 2nd-finger quick tap -> Right Click (works in Trackpad & Direct Touch)
    private var secPointerId = MotionEvent.INVALID_POINTER_ID
    private var secDownMs = 0L
    private var secDownX = 0f
    private var secDownY = 0f
    private var secMovedDp = 0f
    private var holdTapRmbFired = false

    // Game Mode 2-finger pinch-in (wheel UP +120) / pinch-out (wheel DOWN -120)
    private var pinchPrevSpanPx = 0f
    private var pinchAccumDp = 0f
    private var pinchStepRemDp = 0f
    private var pinchTriggered = false
    private var twoFingerMovedDp = 0f

    // 2-finger smooth scroll + crisp Choreographer VSync inertia (Desktop Mode only)
    private var scrollPrevX = 0f
    private var scrollPrevY = 0f
    private var scrollLastMs = 0L
    private var scrollRemY = 0f
    private var scrollRemX = 0f
    private var scrollVelY = 0f
    private var scrollVelX = 0f
    private var scrollAxisLock = 0 // 0=unlocked, 1=vertical, 2=horizontal
    private var scrollMovedDp = 0f
    private var inertiaActive = false
    private var inertiaLastFrameNs = 0L

    // Direct touch ("Chạm") absolute-mouse stabilization + deferred 1-finger LMB hold
    private val mainHandler = Handler(Looper.getMainLooper())
    private val dtFilterX = OneEuroFilter(minCutoff = 14.0f, beta = 0.35f)
    private val dtFilterY = OneEuroFilter(minCutoff = 14.0f, beta = 0.35f)
    private var dtPrimaryId = MotionEvent.INVALID_POINTER_ID
    private var dtDownX = 0f
    private var dtDownY = 0f
    private var dtPrimaryX = 0f
    private var dtPrimaryY = 0f
    private var dtLastTimeMs = 0L
    private var dtBrokeDeadzone = false
    private var dtDownCommitted = false
    private var dtInterceptedTwoFinger = false

    private val tpLongPressRunnable = Runnable {
        if (!dragLocked && maxPointers == 1 && totalMovedDp < 8f &&
            tpActivePointerId != MotionEvent.INVALID_POINTER_ID
        ) {
            dragLocked = true
            NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapButton(NativeCore.BUTTON_LEFT))
            performHapticTick()
        }
    }

    private val dtCommitDownRunnable = Runnable {
        if (!dtDownCommitted && !dtInterceptedTwoFinger &&
            dtPrimaryId != MotionEvent.INVALID_POINTER_ID
        ) {
            commitPendingDirectTouchDown(withHaptic = true)
        }
    }

    private val effectiveAllowGamepad: Boolean
        get() = prefs.allowGamepad || prefs.gameMode

    private val effectiveAbsoluteMouse: Boolean
        get() = if (prefs.gameMode) false else prefs.absoluteMouse

    private val effectiveReverseScroll: Boolean
        get() = if (prefs.gameMode) false else prefs.reverseScroll

    private var capturedMouseButtons = 0
    private var uncapturedMouseHasLast = false
    private var uncapturedMouseLastX = 0f
    private var uncapturedMouseLastY = 0f
    private var uncapturedRemX = 0f
    private var uncapturedRemY = 0f

    // Gamepad state (supports up to 4 controllers + Hold Start mouse emulation)
    private var gamepadMask = 0
    private var gpButtons = 0
    private var gpKeyDpadMask = 0
    private var gpHatDpadMask = 0
    private var gpLeftTrigger = 0
    private var gpRightTrigger = 0
    private var gpLx: Short = 0
    private var gpLy: Short = 0
    private var gpRx: Short = 0
    private var gpRy: Short = 0
    private var gpMouseMode = false
    private var gpStartHeld = false
    private var gpStartToggled = false
    private var gpLmbDown = false
    private var gpRmbDown = false

    private val gpStartHoldRunnable = Runnable {
        if (!gpStartHeld || gpStartToggled || !prefs.gamepadMouse) return@Runnable
        gpMouseMode = !gpMouseMode
        gpStartToggled = true
        // Clear PLAY_FLAG immediately so Start isn't stuck held in-game after toggling mouse mode
        gpButtons = gpButtons and 0x0010.inv()
        if (!gpMouseMode) {
            if (gpLmbDown) {
                gpLmbDown = false
                NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
            }
            if (gpRmbDown) {
                gpRmbDown = false
                NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_RIGHT))
            }
        }
        flushGamepad()
        triggerRumble(0, 12000, 12000)
    }

    private val inertiaFrameCallback = object : Choreographer.FrameCallback {
        override fun doFrame(frameTimeNanos: Long) {
            if (!inertiaActive) return
            val dtSec = if (inertiaLastFrameNs == 0L) {
                1f / displayRefreshHz.coerceIn(60f, 240f)
            } else {
                ((frameTimeNanos - inertiaLastFrameNs) / 1_000_000_000.0).toFloat().coerceIn(0.002f, 0.033f)
            }
            inertiaLastFrameNs = frameTimeNanos

            // Crisp natural friction so scrolling stops cleanly without floating
            val decay = exp(-dtSec * 11.5f)
            scrollVelY *= decay
            scrollVelX *= decay

            val stepY = scrollVelY * dtSec
            val stepX = scrollVelX * dtSec
            emitSmoothScroll(stepX, stepY)

            if (abs(scrollVelY) < 60f && abs(scrollVelX) < 60f) {
                stopScrollInertia()
            } else {
                Choreographer.getInstance().postFrameCallback(this)
            }
        }
    }

    fun stopScrollInertia() {
        if (!inertiaActive) return
        inertiaActive = false
        inertiaLastFrameNs = 0L
        scrollVelY = 0f
        scrollVelX = 0f
        try {
            Choreographer.getInstance().removeFrameCallback(inertiaFrameCallback)
        } catch (_: Throwable) {}
    }

    fun resetInputState() {
        mainHandler.removeCallbacks(tpLongPressRunnable)
        mainHandler.removeCallbacks(dtCommitDownRunnable)
        mainHandler.removeCallbacks(gpStartHoldRunnable)
        secPointerId = MotionEvent.INVALID_POINTER_ID
        secDownMs = 0L
        secMovedDp = 0f
        holdTapRmbFired = false
        pinchPrevSpanPx = 0f
        pinchAccumDp = 0f
        pinchStepRemDp = 0f
        pinchTriggered = false
        twoFingerMovedDp = 0f
        dtPrimaryId = MotionEvent.INVALID_POINTER_ID
        if (dtDownCommitted) {
            dtDownCommitted = false
            NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
        }
        dtInterceptedTwoFinger = false
        dtBrokeDeadzone = false
        stopScrollInertia()
        if (dragLocked) {
            dragLocked = false
            NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
        }
        if (gpLmbDown) {
            gpLmbDown = false
            NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
        }
        if (gpRmbDown) {
            gpRmbDown = false
            NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_RIGHT))
        }
        if (capturedMouseButtons != 0) {
            syncMouseButtonState(0)
        }
        if (gpButtons != 0 || gpLeftTrigger != 0 || gpRightTrigger != 0 ||
            gpLx.toInt() != 0 || gpLy.toInt() != 0 || gpRx.toInt() != 0 || gpRy.toInt() != 0
        ) {
            gpButtons = 0
            gpKeyDpadMask = 0
            gpHatDpadMask = 0
            gpLeftTrigger = 0
            gpRightTrigger = 0
            gpLx = 0
            gpLy = 0
            gpRx = 0
            gpRy = 0
            flushGamepad()
        }
        gpStartHeld = false
        gpStartToggled = false
        uncapturedMouseHasLast = false
        uncapturedRemX = 0f
        uncapturedRemY = 0f
        tpRemX = 0f
        tpRemY = 0f
        scrollRemX = 0f
        scrollRemY = 0f
        scrollMovedDp = 0f
        maxPointers = 0
    }

    fun notifyForceGamepadOneIfNeeded() {
        if (effectiveAllowGamepad && prefs.forceGamepadOne) {
            gamepadMask = gamepadMask or 0x1
            NativeCore.nSendControllerArrival(0, gamepadMask, 0x01, 0xFFFF, 0x03)
            NativeCore.nSendController(0, gamepadMask, 0, 0, 0, 0, 0, 0, 0)
        }
    }

    private fun mapButton(btn: Int): Int {
        if (!prefs.swapMouseButtons) return btn
        return when (btn) {
            NativeCore.BUTTON_LEFT -> NativeCore.BUTTON_RIGHT
            NativeCore.BUTTON_RIGHT -> NativeCore.BUTTON_LEFT
            else -> btn
        }
    }

    private fun performHapticTick() {
        try {
            val vib: Vibrator? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
            } else {
                @Suppress("DEPRECATION")
                context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
            }
            if (vib?.hasVibrator() == true) {
                vib.vibrate(VibrationEffect.createOneShot(18, 90))
            }
        } catch (_: Throwable) {}
    }

    /** Emit an immediate right-click at the current Host cursor position (respects swapMouseButtons). */
    fun sendRightClick() {
        val rmb = mapButton(NativeCore.BUTTON_RIGHT)
        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, rmb)
        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, rmb)
        performHapticTick()
    }

    // ========================================================================
    // Touch, Stylus (S-Pen), and Uncaptured Mouse Events
    // ========================================================================

    fun onTouchEvent(ev: MotionEvent): Boolean {
        val toolType = if (ev.pointerCount > 0) ev.getToolType(0) else MotionEvent.TOOL_TYPE_UNKNOWN

        // 1. Samsung S-Pen / Active Stylus -> Native Sunshine Pen Protocol
        if (toolType == MotionEvent.TOOL_TYPE_STYLUS || toolType == MotionEvent.TOOL_TYPE_ERASER) {
            return handleStylusEvent(ev, toolType == MotionEvent.TOOL_TYPE_ERASER)
        }

        // 2. Uncaptured Mouse (e.g. Samsung DeX / BT mouse before capture)
        if (toolType == MotionEvent.TOOL_TYPE_MOUSE) {
            return handleUncapturedMouse(ev)
        }

        // 3. Touchscreen: Virtual Trackpad vs Direct Touch
        return if (prefs.touchTrackpad) {
            handleVirtualTrackpad(ev)
        } else {
            handleDirectTouch(ev)
        }
    }

    fun onHoverEvent(ev: MotionEvent): Boolean {
        if (ev.pointerCount == 0) return false
        val tool = ev.getToolType(0)
        if (tool == MotionEvent.TOOL_TYPE_STYLUS || tool == MotionEvent.TOOL_TYPE_ERASER) {
            return handleStylusEvent(ev, tool == MotionEvent.TOOL_TYPE_ERASER)
        }
        if (tool == MotionEvent.TOOL_TYPE_MOUSE) {
            if (effectiveAbsoluteMouse) {
                val (nx, ny) = toHostPixel(ev.x, ev.y)
                NativeCore.nSendMousePosition(nx, ny, streamWidth.toShort(), streamHeight.toShort())
            } else {
                when (ev.actionMasked) {
                    MotionEvent.ACTION_HOVER_ENTER -> {
                        uncapturedMouseLastX = ev.x
                        uncapturedMouseLastY = ev.y
                        uncapturedMouseHasLast = true
                        uncapturedRemX = 0f
                        uncapturedRemY = 0f
                    }
                    MotionEvent.ACTION_HOVER_EXIT -> {
                        uncapturedMouseHasLast = false
                        uncapturedRemX = 0f
                        uncapturedRemY = 0f
                    }
                    else -> sendUncapturedRelativeMove(ev.x, ev.y)
                }
            }
            return true
        }
        return false
    }

    fun onGenericMotionEvent(ev: MotionEvent): Boolean {
        // Mouse wheel scroll (uncaptured or DeX)
        if (ev.isFromSource(InputDevice.SOURCE_CLASS_POINTER) && ev.actionMasked == MotionEvent.ACTION_SCROLL) {
            val vScroll = ev.getAxisValue(MotionEvent.AXIS_VSCROLL)
            val hScroll = ev.getAxisValue(MotionEvent.AXIS_HSCROLL)
            val dir = if (effectiveReverseScroll) -1f else 1f
            if (abs(vScroll) > 0.01f) {
                NativeCore.nSendScroll((vScroll * 120f * dir).roundToInt().toShort(), false)
            }
            if (abs(hScroll) > 0.01f) {
                NativeCore.nSendScroll((hScroll * 120f * dir).roundToInt().toShort(), true)
            }
            return true
        }

        // Gamepad analog sticks & triggers
        if (effectiveAllowGamepad && (ev.isFromSource(InputDevice.SOURCE_JOYSTICK) || ev.isFromSource(InputDevice.SOURCE_GAMEPAD))) {
            return handleGamepadMotion(ev)
        }

        return false
    }

    fun onCapturedPointerEvent(ev: MotionEvent): Boolean {
        when (ev.actionMasked) {
            MotionEvent.ACTION_MOVE, MotionEvent.ACTION_HOVER_MOVE -> {
                var sumX = 0f
                var sumY = 0f
                for (h in 0 until ev.historySize) {
                    sumX += ev.getHistoricalX(0, h)
                    sumY += ev.getHistoricalY(0, h)
                }
                sumX += ev.x
                sumY += ev.y
                val dx = sumX.roundToInt().coerceIn(-32767, 32767).toShort()
                val dy = sumY.roundToInt().coerceIn(-32767, 32767).toShort()
                if (dx.toInt() != 0 || dy.toInt() != 0) {
                    NativeCore.nSendMouseMove(dx, dy)
                }
            }
            MotionEvent.ACTION_BUTTON_PRESS, MotionEvent.ACTION_DOWN,
            MotionEvent.ACTION_BUTTON_RELEASE, MotionEvent.ACTION_UP -> {
                syncMouseButtonState(ev.buttonState)
            }
            MotionEvent.ACTION_SCROLL -> {
                val v = ev.getAxisValue(MotionEvent.AXIS_VSCROLL)
                val h = ev.getAxisValue(MotionEvent.AXIS_HSCROLL)
                val dir = if (effectiveReverseScroll) -1f else 1f
                if (abs(v) > 0.01f) NativeCore.nSendScroll((v * 120f * dir).roundToInt().toShort(), false)
                if (abs(h) > 0.01f) NativeCore.nSendScroll((h * 120f * dir).roundToInt().toShort(), true)
            }
        }
        return true
    }

    private fun syncMouseButtonState(newState: Int) {
        val diff = newState xor capturedMouseButtons
        capturedMouseButtons = newState

        fun check(mask: Int, liBtn: Int) {
            if ((diff and mask) != 0) {
                val act = if ((newState and mask) != 0) NativeCore.BUTTON_ACTION_PRESS else NativeCore.BUTTON_ACTION_RELEASE
                NativeCore.nSendMouseButton(act, mapButton(liBtn))
            }
        }
        check(MotionEvent.BUTTON_PRIMARY, NativeCore.BUTTON_LEFT)
        check(MotionEvent.BUTTON_SECONDARY, NativeCore.BUTTON_RIGHT)
        check(MotionEvent.BUTTON_TERTIARY, NativeCore.BUTTON_MIDDLE)
        check(MotionEvent.BUTTON_BACK, NativeCore.BUTTON_X1)
        check(MotionEvent.BUTTON_FORWARD, NativeCore.BUTTON_X2)
    }

    private fun sendUncapturedRelativeMove(x: Float, y: Float) {
        if (!uncapturedMouseHasLast) {
            uncapturedMouseLastX = x
            uncapturedMouseLastY = y
            uncapturedMouseHasLast = true
            return
        }
        val dxPx = x - uncapturedMouseLastX
        val dyPx = y - uncapturedMouseLastY
        uncapturedMouseLastX = x
        uncapturedMouseLastY = y
        val scaleX = streamWidth.coerceAtLeast(320).toFloat() / surfaceWidth.coerceAtLeast(1).toFloat()
        val scaleY = streamHeight.coerceAtLeast(240).toFloat() / surfaceHeight.coerceAtLeast(1).toFloat()
        uncapturedRemX += dxPx * scaleX
        uncapturedRemY += dyPx * scaleY
        val ix = uncapturedRemX.roundToInt().coerceIn(-32767, 32767)
        val iy = uncapturedRemY.roundToInt().coerceIn(-32767, 32767)
        if (ix != 0 || iy != 0) {
            uncapturedRemX -= ix
            uncapturedRemY -= iy
            NativeCore.nSendMouseMove(ix.toShort(), iy.toShort())
        }
    }

    private fun handleUncapturedMouse(ev: MotionEvent): Boolean {
        if (effectiveAbsoluteMouse) {
            val (nx, ny) = toHostPixel(ev.x, ev.y)
            NativeCore.nSendMousePosition(nx, ny, streamWidth.toShort(), streamHeight.toShort())
        } else {
            when (ev.actionMasked) {
                MotionEvent.ACTION_DOWN, MotionEvent.ACTION_BUTTON_PRESS -> {
                    uncapturedMouseLastX = ev.x
                    uncapturedMouseLastY = ev.y
                    uncapturedMouseHasLast = true
                }
                MotionEvent.ACTION_MOVE -> sendUncapturedRelativeMove(ev.x, ev.y)
            }
        }
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN, MotionEvent.ACTION_BUTTON_PRESS,
            MotionEvent.ACTION_UP, MotionEvent.ACTION_BUTTON_RELEASE -> {
                syncMouseButtonState(ev.buttonState)
            }
        }
        return true
    }

    private fun handleStylusEvent(ev: MotionEvent, isEraser: Boolean): Boolean {
        val flags = NativeCore.nHostFeatureFlags()
        val liEvent = when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> NativeCore.LI_TOUCH_EVENT_DOWN
            MotionEvent.ACTION_MOVE -> NativeCore.LI_TOUCH_EVENT_MOVE
            MotionEvent.ACTION_UP -> NativeCore.LI_TOUCH_EVENT_UP
            MotionEvent.ACTION_CANCEL -> NativeCore.LI_TOUCH_EVENT_CANCEL
            MotionEvent.ACTION_HOVER_MOVE, MotionEvent.ACTION_HOVER_ENTER -> NativeCore.LI_TOUCH_EVENT_HOVER
            MotionEvent.ACTION_HOVER_EXIT -> 0x06 // LI_TOUCH_EVENT_HOVER_LEAVE
            else -> return true
        }

        if ((flags and NativeCore.LI_FF_PEN_TOUCH_EVENTS) != 0) {
            val tool = if (isEraser) NativeCore.LI_TOOL_TYPE_ERASER else NativeCore.LI_TOOL_TYPE_PEN
            val penBtns = if ((ev.buttonState and MotionEvent.BUTTON_STYLUS_PRIMARY) != 0) {
                NativeCore.LI_PEN_BUTTON_PRIMARY
            } else 0

            if (ev.actionMasked == MotionEvent.ACTION_MOVE && ev.historySize > 0) {
                for (h in 0 until ev.historySize) {
                    val (hu, hv) = toNormalizedVideo(ev.getHistoricalX(0, h), ev.getHistoricalY(0, h))
                    val hTilt = Math.toDegrees(ev.getHistoricalAxisValue(MotionEvent.AXIS_TILT, 0, h).toDouble())
                        .roundToInt().coerceIn(0, 90)
                    val hPres = ev.getHistoricalPressure(0, h).coerceIn(0f, 1f)
                    NativeCore.nSendPen(
                        liEvent, tool, penBtns, hu, hv, hPres,
                        0f, 0f, NativeCore.LI_ROT_UNKNOWN, hTilt
                    )
                }
            }

            val (u, v) = toNormalizedVideo(ev.x, ev.y)
            val tiltRad = ev.getAxisValue(MotionEvent.AXIS_TILT)
            val tiltDeg = Math.toDegrees(tiltRad.toDouble()).roundToInt().coerceIn(0, 90)
            val pressure = ev.pressure.coerceIn(0f, 1f)
            val rc = NativeCore.nSendPen(
                liEvent, tool, penBtns, u, v, pressure,
                0f, 0f, NativeCore.LI_ROT_UNKNOWN, tiltDeg
            )
            if (rc == 0) return true
        }

        // Fallback if Host does not advertise pen events -> exact absolute mouse + click
        val (hx, hy) = toHostPixel(ev.x, ev.y)
        NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                val btn = if ((ev.buttonState and MotionEvent.BUTTON_STYLUS_PRIMARY) != 0) {
                    NativeCore.BUTTON_RIGHT
                } else NativeCore.BUTTON_LEFT
                NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapButton(btn))
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_RIGHT))
            }
        }
        return true
    }

    // ========================================================================
    // Shared 2-Finger Gesture Core:
    // - 1-finger hold + 2nd-finger quick tap -> Right Click (all modes)
    // - Game Mode ON: Pinch-in -> Wheel UP (+120), Pinch-out -> Wheel DOWN (-120)
    //                 (parallel 2-finger scroll disabled; fixed direction ignoring reverseScroll)
    // - Game Mode OFF: Smooth VSync 2-finger parallel scroll (respects reverseScroll)
    // ========================================================================

    private fun pointerSpanPx(ev: MotionEvent): Float {
        if (ev.pointerCount < 2) return 0f
        val dx = ev.getX(0) - ev.getX(1)
        val dy = ev.getY(0) - ev.getY(1)
        return hypot(dx.toDouble(), dy.toDouble()).toFloat()
    }

    private fun beginTwoFingerGesture(ev: MotionEvent, nowMs: Long) {
        stopScrollInertia()
        val idx = ev.actionIndex
        secPointerId = ev.getPointerId(idx)
        secDownMs = nowMs
        secDownX = ev.getX(idx)
        secDownY = ev.getY(idx)
        secMovedDp = 0f
        holdTapRmbFired = false

        pinchPrevSpanPx = pointerSpanPx(ev)
        pinchAccumDp = 0f
        pinchStepRemDp = 0f
        pinchTriggered = false
        twoFingerMovedDp = 0f

        scrollPrevX = avgX(ev)
        scrollPrevY = avgY(ev)
        scrollLastMs = nowMs
        scrollRemX = 0f
        scrollRemY = 0f
        scrollVelX = 0f
        scrollVelY = 0f
        scrollAxisLock = 0
        scrollMovedDp = 0f
    }

    private fun updateTwoFingerMove(ev: MotionEvent, nowMs: Long) {
        val secIdx = ev.findPointerIndex(secPointerId)
        if (secIdx >= 0) {
            val dist = hypot(
                ((ev.getX(secIdx) - secDownX) / density).toDouble(),
                ((ev.getY(secIdx) - secDownY) / density).toDouble()
            ).toFloat()
            if (dist > secMovedDp) secMovedDp = dist
        }

        if (prefs.gameMode) {
            // Always track 2-finger centroid travel so parallel 2-finger swipes in Game Mode
            // are never mistaken for stationary 2-finger RMB taps on release!
            val cx = avgX(ev)
            val cy = avgY(ev)
            val cDistDp = hypot(((cx - scrollPrevX) / density).toDouble(), ((cy - scrollPrevY) / density).toDouble()).toFloat()
            scrollPrevX = cx
            scrollPrevY = cy
            if (cDistDp in 0.05f..160f) {
                twoFingerMovedDp += cDistDp
            }

            val curSpanPx = pointerSpanPx(ev)
            if (pinchPrevSpanPx > 0f && curSpanPx > 0f) {
                val deltaSpanDp = (curSpanPx - pinchPrevSpanPx) / density
                if (abs(deltaSpanDp) <= 160f) {
                    pinchAccumDp += deltaSpanDp
                    val stepDp = 14f
                    if (!pinchTriggered && abs(pinchAccumDp) >= stepDp) {
                        pinchTriggered = true
                        pinchStepRemDp = pinchAccumDp
                    } else if (pinchTriggered) {
                        pinchStepRemDp += deltaSpanDp
                    }
                    if (pinchTriggered) {
                        while (pinchStepRemDp <= -stepDp) {
                            // Pinch IN (chụm vào trong) => Mouse Wheel UP (+120)
                            pinchStepRemDp += stepDp
                            NativeCore.nSendScroll(120.toShort(), false)
                        }
                        while (pinchStepRemDp >= stepDp) {
                            // Pinch OUT (vuốt 2 ngón ra ngoài) => Mouse Wheel DOWN (-120)
                            pinchStepRemDp -= stepDp
                            NativeCore.nSendScroll((-120).toShort(), false)
                        }
                    }
                }
            }
            pinchPrevSpanPx = curSpanPx
        } else {
            for (h in 0 until ev.historySize) {
                processTwoFingerScrollSample(
                    avgHistoricalX(ev, h),
                    avgHistoricalY(ev, h),
                    ev.getHistoricalEventTime(h)
                )
            }
            processTwoFingerScrollSample(avgX(ev), avgY(ev), nowMs)
            twoFingerMovedDp = scrollMovedDp
        }
    }

    private fun isHoldTapRightClick(ev: MotionEvent, nowMs: Long): Boolean {
        val upId = ev.getPointerId(ev.actionIndex)
        return !pinchTriggered &&
            twoFingerMovedDp < 10f &&
            scrollMovedDp < 10f &&
            !holdTapRmbFired &&
            upId == secPointerId &&
            (nowMs - secDownMs) < 320L &&
            secMovedDp < 18f
    }

    // ========================================================================
    // Host-Synced 1:1 Virtual Trackpad (Zero Double-Accel, Zero Drift, Sub-Pixel Exact)
    // ========================================================================

    private fun handleVirtualTrackpad(ev: MotionEvent): Boolean {
        val nowMs = ev.eventTime
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                mainHandler.removeCallbacks(tpLongPressRunnable)
                stopScrollInertia()
                tpActivePointerId = ev.getPointerId(0)
                tpLastX = ev.x
                tpLastY = ev.y
                tpRemX = 0f
                tpRemY = 0f

                downTimeMs = nowMs
                totalMovedDp = 0f
                maxPointers = 1
                secPointerId = MotionEvent.INVALID_POINTER_ID
                holdTapRmbFired = false
                pinchTriggered = false
                pinchAccumDp = 0f
                pinchStepRemDp = 0f
                scrollRemY = 0f
                scrollRemX = 0f
                scrollVelY = 0f
                scrollVelX = 0f
                scrollAxisLock = 0
                scrollMovedDp = 0f

                // Double-tap-and-hold initiates immediate LMB drag; stationary long-press (~380ms) also holds LMB
                if (nowMs - lastTapUpMs < 250L) {
                    dragLocked = true
                    NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapButton(NativeCore.BUTTON_LEFT))
                } else {
                    mainHandler.postDelayed(tpLongPressRunnable, 380L)
                }
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                mainHandler.removeCallbacks(tpLongPressRunnable)
                maxPointers = maxOf(maxPointers, ev.pointerCount)
                if (dragLocked) {
                    dragLocked = false
                    NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                }
                beginTwoFingerGesture(ev, nowMs)
            }

            MotionEvent.ACTION_POINTER_UP -> {
                val upIdx = ev.actionIndex
                if (ev.pointerCount - 1 >= 2) {
                    scrollPrevX = avgXExcluding(ev, upIdx)
                    scrollPrevY = avgYExcluding(ev, upIdx)
                    scrollLastMs = nowMs
                } else if (ev.pointerCount == 2) {
                    if (isHoldTapRightClick(ev, nowMs)) {
                        holdTapRmbFired = true
                        sendRightClick()
                    } else if (!prefs.gameMode && scrollMovedDp > 8f) {
                        maybeStartScrollInertia()
                    }
                    val remIdx = if (upIdx == 0) 1 else 0
                    tpActivePointerId = ev.getPointerId(remIdx)
                    tpLastX = ev.getX(remIdx)
                    tpLastY = ev.getY(remIdx)
                    tpRemX = 0f
                    tpRemY = 0f
                }
            }

            MotionEvent.ACTION_MOVE -> {
                if (ev.pointerCount == 1 && maxPointers == 1) {
                    val pIdx = ev.findPointerIndex(tpActivePointerId).let { if (it >= 0) it else 0 }
                    val curX = ev.getX(pIdx)
                    val curY = ev.getY(pIdx)
                    val dxPx = curX - tpLastX
                    val dyPx = curY - tpLastY
                    tpLastX = curX
                    tpLastY = curY

                    val distDp = hypot((dxPx / density).toDouble(), (dyPx / density).toDouble()).toFloat()
                    // Ignore sub-0.08dp capacitive static noise and rare >180dp OEM digitizer glitch spikes
                    if (distDp > 0.08f && distDp < 180f) {
                        totalMovedDp += distDp
                        if (totalMovedDp >= 8f && !dragLocked) {
                            mainHandler.removeCallbacks(tpLongPressRunnable)
                        }

                        // True 1:1 Host-to-Surface scaling automatically synced to Host resolution
                        // (1080p / 1440p / 4K) and phone/tablet surface size (Portrait / Landscape).
                        val hostScaleX = streamWidth.coerceAtLeast(320).toFloat() / surfaceWidth.coerceAtLeast(1).toFloat()
                        val hostScaleY = streamHeight.coerceAtLeast(240).toFloat() / surfaceHeight.coerceAtLeast(1).toFloat()
                        val syncDamping = 0.78f

                        tpRemX += dxPx * hostScaleX * syncDamping
                        tpRemY += dyPx * hostScaleY * syncDamping
                        flushTrackpadMove()
                    }
                } else if (ev.pointerCount >= 2) {
                    updateTwoFingerMove(ev, nowMs)
                }
            }

            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                mainHandler.removeCallbacks(tpLongPressRunnable)
                val isCancel = ev.actionMasked == MotionEvent.ACTION_CANCEL
                if (dragLocked) {
                    dragLocked = false
                    NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                } else if (!isCancel && !holdTapRmbFired && !pinchTriggered) {
                    val dt = nowMs - downTimeMs
                    val isSingleTap = maxPointers == 1 && dt < 260L && totalMovedDp < 10.5f && scrollMovedDp < 8f
                    val isThreeFingerTap = maxPointers >= 3 && dt < 380L && totalMovedDp < 18f && scrollMovedDp < 14f && twoFingerMovedDp < 12f
                    if (isSingleTap || isThreeFingerTap) {
                        val btn = if (isThreeFingerTap) NativeCore.BUTTON_MIDDLE else NativeCore.BUTTON_LEFT
                        val mapped = mapButton(btn)
                        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapped)
                        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapped)
                        if (isSingleTap) {
                            lastTapUpMs = nowMs
                        }
                    } else if (!prefs.gameMode && maxPointers >= 2 && scrollMovedDp > 8f && !inertiaActive) {
                        maybeStartScrollInertia()
                    }
                }
                holdTapRmbFired = false
                pinchTriggered = false
                pinchAccumDp = 0f
                pinchStepRemDp = 0f
                secPointerId = MotionEvent.INVALID_POINTER_ID
                maxPointers = 0
                tpActivePointerId = MotionEvent.INVALID_POINTER_ID
                tpRemX = 0f
                tpRemY = 0f
            }
        }
        return true
    }

    private fun flushTrackpadMove() {
        val ix = tpRemX.roundToInt().coerceIn(-32767, 32767)
        val iy = tpRemY.roundToInt().coerceIn(-32767, 32767)
        if (ix != 0 || iy != 0) {
            tpRemX -= ix
            tpRemY -= iy
            NativeCore.nSendMouseMove(ix.toShort(), iy.toShort())
        }
    }

    private fun processTwoFingerScrollSample(cx: Float, cy: Float, timeMs: Long) {
        val dxDp = (cx - scrollPrevX) / density
        val dyDp = (cy - scrollPrevY) / density
        scrollPrevX = cx
        scrollPrevY = cy

        val dtSec = ((timeMs - scrollLastMs).coerceAtLeast(1L) / 1000f).coerceIn(0.004f, 0.05f)
        scrollLastMs = timeMs

        val distDp = hypot(dxDp.toDouble(), dyDp.toDouble()).toFloat()
        if (distDp <= 0.05f || distDp > 160f) return
        totalMovedDp += distDp
        scrollMovedDp += distDp
        // Require 6dp travel before emitting the first wheel tick so 1-finger hold + 2nd-finger tap RMB never emits stray scroll
        if (scrollMovedDp < 6f) return

        // Soft dominant-axis lock avoids accidental horizontal drift while scrolling vertically
        if (scrollAxisLock == 0 && scrollMovedDp > 5f) {
            scrollAxisLock = if (abs(dyDp) >= abs(dxDp) * 1.15f) 1 else if (abs(dxDp) >= abs(dyDp) * 1.15f) 2 else 0
        }

        val dir = if (effectiveReverseScroll) -1f else 1f
        val rawWheelY = if (scrollAxisLock == 2) 0f else dyDp * 2.6f * dir
        val rawWheelX = if (scrollAxisLock == 1) 0f else dxDp * 2.4f * dir

        val instVelY = rawWheelY / dtSec
        val instVelX = rawWheelX / dtSec
        scrollVelY = scrollVelY * 0.70f + instVelY * 0.30f
        scrollVelX = scrollVelX * 0.70f + instVelX * 0.30f

        emitSmoothScroll(rawWheelX, rawWheelY)
    }

    private fun emitSmoothScroll(deltaX: Float, deltaY: Float) {
        scrollRemY += deltaY
        scrollRemX += deltaX
        if (abs(scrollRemY) >= 4f) {
            val emit = scrollRemY.roundToInt().coerceIn(-900, 900)
            scrollRemY -= emit
            if (emit != 0) NativeCore.nSendScroll(emit.toShort(), false)
        }
        if (abs(scrollRemX) >= 4f) {
            val emit = scrollRemX.roundToInt().coerceIn(-900, 900)
            scrollRemX -= emit
            if (emit != 0) NativeCore.nSendScroll(emit.toShort(), true)
        }
    }

    private fun maybeStartScrollInertia() {
        val peak = maxOf(abs(scrollVelY), abs(scrollVelX))
        if (peak < 380f) return
        scrollVelY = scrollVelY.coerceIn(-2400f, 2400f)
        scrollVelX = scrollVelX.coerceIn(-2400f, 2400f)
        inertiaActive = true
        inertiaLastFrameNs = 0L
        Choreographer.getInstance().postFrameCallback(inertiaFrameCallback)
    }

    private fun commitPendingDirectTouchDown(withHaptic: Boolean) {
        if (dtDownCommitted) return
        dtDownCommitted = true
        mainHandler.removeCallbacks(dtCommitDownRunnable)
        val (hx, hy) = toHostPixel(dtPrimaryX, dtPrimaryY)
        NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapButton(NativeCore.BUTTON_LEFT))
        if (withHaptic) {
            performHapticTick()
        }
    }

    // ========================================================================
    // Direct Touch ("Chạm") — 100% Absolute Mouse LMB Hold + Hold-1-Tap-2 RMB
    // Uses absolute mouse buttons instead of Windows WM_TOUCH so long-press ALWAYS
    // holds Left Mouse Button cleanly and NEVER triggers Windows' touch right-click menu.
    // ========================================================================

    private fun handleDirectTouch(ev: MotionEvent): Boolean {
        val nowMs = ev.eventTime
        when (ev.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                mainHandler.removeCallbacks(dtCommitDownRunnable)
                stopScrollInertia()
                dtInterceptedTwoFinger = false
                dtDownCommitted = false
                holdTapRmbFired = false
                pinchTriggered = false
                pinchAccumDp = 0f
                pinchStepRemDp = 0f
                twoFingerMovedDp = 0f
                secPointerId = MotionEvent.INVALID_POINTER_ID

                dtPrimaryId = ev.getPointerId(0)
                val x = ev.getX(0)
                val y = ev.getY(0)
                dtDownX = x
                dtDownY = y
                dtPrimaryX = x
                dtPrimaryY = y
                dtLastTimeMs = nowMs
                dtFilterX.resetTo(x)
                dtFilterY.resetTo(y)
                dtBrokeDeadzone = prefs.gameMode

                val (hx, hy) = toHostPixel(x, y)
                NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
                // Hold stationary ~380ms -> LMB Hold + haptic; drag >=5dp -> immediate LMB Drag;
                // touching 2nd finger cancels pending LMB so Hold-1 + Tap-2 RMB / Pinch / Scroll stays 100% clean.
                mainHandler.postDelayed(dtCommitDownRunnable, 380L)
            }

            MotionEvent.ACTION_POINTER_DOWN -> {
                mainHandler.removeCallbacks(dtCommitDownRunnable)
                if (!dtInterceptedTwoFinger) {
                    dtInterceptedTwoFinger = true
                    val pIdx = ev.findPointerIndex(dtPrimaryId)
                    if (pIdx >= 0) {
                        dtPrimaryX = ev.getX(pIdx)
                        dtPrimaryY = ev.getY(pIdx)
                    }
                    if (dtDownCommitted) {
                        dtDownCommitted = false
                        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                    }
                }
                beginTwoFingerGesture(ev, nowMs)
            }

            MotionEvent.ACTION_MOVE -> {
                if (dtInterceptedTwoFinger) {
                    if (ev.pointerCount >= 2) {
                        updateTwoFingerMove(ev, nowMs)
                    }
                    return true
                }
                val pIdx = ev.findPointerIndex(dtPrimaryId).let { if (it >= 0) it else 0 }
                val curX = ev.getX(pIdx)
                val curY = ev.getY(pIdx)
                val commitMovePx = 5.0f * density
                val deadzonePx = 1.8f * density

                if (!dtDownCommitted) {
                    val moveDist = hypot((curX - dtDownX).toDouble(), (curY - dtDownY).toDouble()).toFloat()
                    if (moveDist < commitMovePx) {
                        return true
                    }
                    // Finger began dragging -> press LMB at exact initial touch origin immediately
                    dtPrimaryX = dtDownX
                    dtPrimaryY = dtDownY
                    commitPendingDirectTouchDown(withHaptic = false)
                }

                dtPrimaryX = curX
                dtPrimaryY = curY
                if (prefs.gameMode) {
                    dtBrokeDeadzone = true
                    dtLastTimeMs = nowMs
                    val (hx, hy) = toHostPixel(curX, curY)
                    NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
                    return true
                }

                var fx = curX
                var fy = curY
                for (h in 0 until ev.historySize) {
                    val hTime = ev.getHistoricalEventTime(h)
                    val hDt = ((hTime - dtLastTimeMs).coerceAtLeast(1L) / 1000f).coerceIn(0.002f, 0.05f)
                    dtLastTimeMs = hTime
                    fx = dtFilterX.filter(ev.getHistoricalX(pIdx, h), hDt)
                    fy = dtFilterY.filter(ev.getHistoricalY(pIdx, h), hDt)
                }
                val dt = ((nowMs - dtLastTimeMs).coerceAtLeast(1L) / 1000f).coerceIn(0.002f, 0.05f)
                dtLastTimeMs = nowMs
                fx = dtFilterX.filter(curX, dt)
                fy = dtFilterY.filter(curY, dt)

                if (!dtBrokeDeadzone) {
                    val dist = hypot((curX - dtDownX).toDouble(), (curY - dtDownY).toDouble()).toFloat()
                    if (dist < deadzonePx) return true
                    dtBrokeDeadzone = true
                }
                val (hx, hy) = toHostPixel(fx, fy)
                NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
            }

            MotionEvent.ACTION_POINTER_UP -> {
                if (dtInterceptedTwoFinger) {
                    val upIdx = ev.actionIndex
                    if (ev.pointerCount - 1 >= 2) {
                        scrollPrevX = avgXExcluding(ev, upIdx)
                        scrollPrevY = avgYExcluding(ev, upIdx)
                        scrollLastMs = nowMs
                    } else if (ev.pointerCount == 2) {
                        if (isHoldTapRightClick(ev, nowMs)) {
                            holdTapRmbFired = true
                            val (hx, hy) = toHostPixel(dtPrimaryX, dtPrimaryY)
                            NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
                            sendRightClick()
                        } else if (!prefs.gameMode && scrollMovedDp > 8f) {
                            maybeStartScrollInertia()
                        }
                    }
                }
            }

            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                mainHandler.removeCallbacks(dtCommitDownRunnable)
                val isCancel = ev.actionMasked == MotionEvent.ACTION_CANCEL
                if (dtInterceptedTwoFinger) {
                    if (!isCancel && !prefs.gameMode && !pinchTriggered && scrollMovedDp > 8f && !inertiaActive) {
                        maybeStartScrollInertia()
                    }
                    dtInterceptedTwoFinger = false
                } else if (!isCancel) {
                    if (!dtDownCommitted) {
                        val (hx, hy) = toHostPixel(dtDownX, dtDownY)
                        NativeCore.nSendMousePosition(hx, hy, streamWidth.toShort(), streamHeight.toShort())
                        NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_PRESS, mapButton(NativeCore.BUTTON_LEFT))
                    }
                    NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                } else if (dtDownCommitted) {
                    NativeCore.nSendMouseButton(NativeCore.BUTTON_ACTION_RELEASE, mapButton(NativeCore.BUTTON_LEFT))
                }
                dtDownCommitted = false
                dtBrokeDeadzone = false
                holdTapRmbFired = false
                pinchTriggered = false
                pinchAccumDp = 0f
                pinchStepRemDp = 0f
                twoFingerMovedDp = 0f
                secPointerId = MotionEvent.INVALID_POINTER_ID
                dtPrimaryId = MotionEvent.INVALID_POINTER_ID
            }
        }
        return true
    }

    // ========================================================================
    // Keyboard & Gamepad Buttons
    // ========================================================================

    fun isGamepadEvent(ev: KeyEvent): Boolean {
        return (ev.source and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
            (ev.source and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
    }

    fun onKeyEvent(ev: KeyEvent): Boolean {
        if (isGamepadEvent(ev) && effectiveAllowGamepad) {
            if (handleGamepadKey(ev)) return true
        }

        if (ev.keyCode == KeyEvent.KEYCODE_VOLUME_UP ||
            ev.keyCode == KeyEvent.KEYCODE_VOLUME_DOWN ||
            ev.keyCode == KeyEvent.KEYCODE_VOLUME_MUTE
        ) {
            return false
        }

        if (ev.action == KeyEvent.ACTION_MULTIPLE) {
            @Suppress("DEPRECATION")
            val chars = ev.characters
            if (!chars.isNullOrEmpty()) {
                NativeCore.nSendUtf8Text(chars)
                return true
            }
            return false
        }
        if (ev.action != KeyEvent.ACTION_DOWN && ev.action != KeyEvent.ACTION_UP) {
            return false
        }

        val vk = androidKeyToWinVk(ev.keyCode)
        if (vk != 0) {
            val action = if (ev.action == KeyEvent.ACTION_DOWN) NativeCore.KEY_ACTION_DOWN else NativeCore.KEY_ACTION_UP
            var mods = 0
            if (ev.isShiftPressed) mods = mods or NativeCore.MODIFIER_SHIFT.toInt()
            if (ev.isCtrlPressed) mods = mods or NativeCore.MODIFIER_CTRL.toInt()
            if (ev.isAltPressed) mods = mods or NativeCore.MODIFIER_ALT.toInt()
            if (ev.isMetaPressed) mods = mods or NativeCore.MODIFIER_META.toInt()
            if (isExtendedWinVk(vk) || ev.keyCode == KeyEvent.KEYCODE_NUMPAD_ENTER) {
                mods = mods or NativeCore.MODIFIER_EXTENDED.toInt()
            }
            NativeCore.nSendKey((0x8000 or (vk and 0xFF)).toShort(), action, mods.toByte(), 0)
            return true
        }

        if (ev.action == KeyEvent.ACTION_DOWN) {
            val ch = ev.unicodeChar
            if (ch > 0) {
                NativeCore.nSendUtf8Text(String(Character.toChars(ch)))
                return true
            }
        }
        return false
    }

    private fun isExtendedWinVk(vk: Int): Boolean {
        return when (vk) {
            0x21, 0x22, 0x23, 0x24, // PgUp, PgDn, End, Home
            0x25, 0x26, 0x27, 0x28, // Left, Up, Right, Down
            0x2D, 0x2E,             // Insert, Delete
            0x5B, 0x5C,             // LWin, RWin
            0xA3, 0xA5 -> true      // RCtrl, RAlt
            else -> false
        }
    }

    fun sendQuickWinKey(vk: Int, modifiers: Byte = 0) {
        val mInt = modifiers.toInt()
        val modList = ArrayList<Pair<Int, Int>>(4)
        if ((mInt and NativeCore.MODIFIER_CTRL.toInt()) != 0) modList.add(0xA2 to NativeCore.MODIFIER_CTRL.toInt())
        if ((mInt and NativeCore.MODIFIER_ALT.toInt()) != 0) modList.add(0xA4 to NativeCore.MODIFIER_ALT.toInt())
        if ((mInt and NativeCore.MODIFIER_SHIFT.toInt()) != 0) modList.add(0xA0 to NativeCore.MODIFIER_SHIFT.toInt())
        if ((mInt and NativeCore.MODIFIER_META.toInt()) != 0) modList.add(0x5B to NativeCore.MODIFIER_META.toInt())

        var heldMods = 0
        for ((modVk, modBit) in modList) {
            heldMods = heldMods or modBit
            val modFlags = heldMods or (if (isExtendedWinVk(modVk)) NativeCore.MODIFIER_EXTENDED.toInt() else 0)
            NativeCore.nSendKey((0x8000 or (modVk and 0xFF)).toShort(), NativeCore.KEY_ACTION_DOWN, modFlags.toByte(), 0)
        }

        val keyMods = heldMods or (if (isExtendedWinVk(vk)) NativeCore.MODIFIER_EXTENDED.toInt() else 0)
        val code = (0x8000 or (vk and 0xFF)).toShort()
        NativeCore.nSendKey(code, NativeCore.KEY_ACTION_DOWN, keyMods.toByte(), 0)
        NativeCore.nSendKey(code, NativeCore.KEY_ACTION_UP, keyMods.toByte(), 0)

        for (i in modList.lastIndex downTo 0) {
            val (modVk, modBit) = modList[i]
            heldMods = heldMods and modBit.inv()
            val modFlags = heldMods or (if (isExtendedWinVk(modVk)) NativeCore.MODIFIER_EXTENDED.toInt() else 0)
            NativeCore.nSendKey((0x8000 or (modVk and 0xFF)).toShort(), NativeCore.KEY_ACTION_UP, modFlags.toByte(), 0)
        }
    }

    /**
     * Route committed/composing IME text cleanly to the Host PC:
     * - Control characters (`\n`, `\t`) use native Win32 VK (`VK_RETURN`, `VK_TAB`) so Enter/Tab work everywhere.
     * - Printable text & Vietnamese/Unicode/Emoji use `LiSendUtf8TextEvent` (`KEYEVENTF_UNICODE`), avoiding
     *   double-processing by Host UniKey/EVKey or CapsLock mismatches while remaining 100% layout-independent.
     */
    fun sendSmartText(text: String) {
        if (text.isEmpty()) return
        val buf = StringBuilder()
        fun flushBuf() {
            if (buf.isNotEmpty()) {
                NativeCore.nSendUtf8Text(buf.toString())
                buf.setLength(0)
            }
        }
        for (ch in text) {
            when (ch) {
                '\r' -> {}
                '\n' -> {
                    flushBuf()
                    sendQuickWinKey(0x0D, 0)
                }
                '\t' -> {
                    flushBuf()
                    sendQuickWinKey(0x09, 0)
                }
                else -> buf.append(ch)
            }
        }
        flushBuf()
    }

    private fun handleGamepadKey(ev: KeyEvent): Boolean {
        if (ev.action != KeyEvent.ACTION_DOWN && ev.action != KeyEvent.ACTION_UP) return false
        val down = ev.action == KeyEvent.ACTION_DOWN
        val swap = prefs.swapFaceButtons

        if (ev.keyCode == KeyEvent.KEYCODE_BUTTON_START && prefs.gamepadMouse) {
            if (down) {
                if (!gpStartHeld) {
                    gpStartHeld = true
                    gpStartToggled = false
                    mainHandler.removeCallbacks(gpStartHoldRunnable)
                    mainHandler.postDelayed(gpStartHoldRunnable, 750L)
                } else if (gpStartToggled) {
                    return true
                }
            } else {
                gpStartHeld = false
                mainHandler.removeCallbacks(gpStartHoldRunnable)
                if (gpStartToggled) {
                    gpStartToggled = false
                    gpButtons = gpButtons and 0x0010.inv()
                    flushGamepad()
                    return true
                }
            }
        }

        if (gpMouseMode) {
            when (ev.keyCode) {
                KeyEvent.KEYCODE_BUTTON_A -> {
                    if (down != gpLmbDown) {
                        gpLmbDown = down
                        NativeCore.nSendMouseButton(
                            if (down) NativeCore.BUTTON_ACTION_PRESS else NativeCore.BUTTON_ACTION_RELEASE,
                            mapButton(NativeCore.BUTTON_LEFT)
                        )
                    }
                    return true
                }
                KeyEvent.KEYCODE_BUTTON_B -> {
                    if (down != gpRmbDown) {
                        gpRmbDown = down
                        NativeCore.nSendMouseButton(
                            if (down) NativeCore.BUTTON_ACTION_PRESS else NativeCore.BUTTON_ACTION_RELEASE,
                            mapButton(NativeCore.BUTTON_RIGHT)
                        )
                    }
                    return true
                }
            }
        }

        val dpadBit = when (ev.keyCode) {
            KeyEvent.KEYCODE_DPAD_UP -> 0x0001
            KeyEvent.KEYCODE_DPAD_DOWN -> 0x0002
            KeyEvent.KEYCODE_DPAD_LEFT -> 0x0004
            KeyEvent.KEYCODE_DPAD_RIGHT -> 0x0008
            else -> 0
        }
        if (dpadBit != 0) {
            gpKeyDpadMask = if (down) gpKeyDpadMask or dpadBit else gpKeyDpadMask and dpadBit.inv()
            gpButtons = (gpButtons and 0x000F.inv()) or gpKeyDpadMask or gpHatDpadMask
            flushGamepad()
            return true
        }

        val bit = when (ev.keyCode) {
            KeyEvent.KEYCODE_BUTTON_A -> if (swap) 0x2000 else 0x1000
            KeyEvent.KEYCODE_BUTTON_B -> if (swap) 0x1000 else 0x2000
            KeyEvent.KEYCODE_BUTTON_X -> if (swap) 0x8000 else 0x4000
            KeyEvent.KEYCODE_BUTTON_Y -> if (swap) 0x4000 else 0x8000
            KeyEvent.KEYCODE_BUTTON_START -> 0x0010
            KeyEvent.KEYCODE_BUTTON_SELECT -> 0x0020
            KeyEvent.KEYCODE_BUTTON_THUMBL -> 0x0040
            KeyEvent.KEYCODE_BUTTON_THUMBR -> 0x0080
            KeyEvent.KEYCODE_BUTTON_L1 -> 0x0100
            KeyEvent.KEYCODE_BUTTON_R1 -> 0x0200
            KeyEvent.KEYCODE_BUTTON_MODE -> 0x0400
            else -> return false
        }
        gpButtons = if (down) gpButtons or bit else gpButtons and bit.inv()
        flushGamepad()
        return true
    }

    private fun handleGamepadMotion(ev: MotionEvent): Boolean {
        val lx = deadzone(ev.getAxisValue(MotionEvent.AXIS_X))
        val ly = deadzone(-ev.getAxisValue(MotionEvent.AXIS_Y))
        val rx = deadzone(ev.getAxisValue(MotionEvent.AXIS_Z))
        val ry = deadzone(-ev.getAxisValue(MotionEvent.AXIS_RZ))
        val hatX = ev.getAxisValue(MotionEvent.AXIS_HAT_X)
        val hatY = ev.getAxisValue(MotionEvent.AXIS_HAT_Y)

        if (gpMouseMode) {
            val mdx = (lx * 14f).roundToInt().toShort()
            val mdy = (-ly * 14f).roundToInt().toShort()
            if (mdx.toInt() != 0 || mdy.toInt() != 0) {
                NativeCore.nSendMouseMove(mdx, mdy)
            }
            return true
        }

        var hatMask = 0
        if (hatY < -0.5f) hatMask = hatMask or 0x0001
        if (hatY > 0.5f) hatMask = hatMask or 0x0002
        if (hatX < -0.5f) hatMask = hatMask or 0x0004
        if (hatX > 0.5f) hatMask = hatMask or 0x0008
        gpHatDpadMask = hatMask
        gpButtons = (gpButtons and 0x000F.inv()) or gpKeyDpadMask or gpHatDpadMask

        val lt = maxOf(ev.getAxisValue(MotionEvent.AXIS_LTRIGGER), ev.getAxisValue(MotionEvent.AXIS_BRAKE))
        val rt = maxOf(ev.getAxisValue(MotionEvent.AXIS_RTRIGGER), ev.getAxisValue(MotionEvent.AXIS_GAS))

        gpLeftTrigger = (lt.coerceIn(0f, 1f) * 255f).roundToInt()
        gpRightTrigger = (rt.coerceIn(0f, 1f) * 255f).roundToInt()
        gpLx = (lx * 32767f).roundToInt().coerceIn(-32768, 32767).toShort()
        gpLy = (ly * 32767f).roundToInt().coerceIn(-32768, 32767).toShort()
        gpRx = (rx * 32767f).roundToInt().coerceIn(-32768, 32767).toShort()
        gpRy = (ry * 32767f).roundToInt().coerceIn(-32768, 32767).toShort()
        flushGamepad()
        return true
    }

    private fun flushGamepad() {
        if ((gamepadMask and 0x1) == 0) {
            gamepadMask = gamepadMask or 0x1
            NativeCore.nSendControllerArrival(0, gamepadMask, 0x01, 0xFFFF, 0x03)
        }
        NativeCore.nSendController(
            0, gamepadMask, gpButtons, gpLeftTrigger, gpRightTrigger, gpLx, gpLy, gpRx, gpRy
        )
    }

    fun triggerRumble(controllerNumber: Int, lowFreq: Int, highFreq: Int) {
        if (!effectiveAllowGamepad) return
        val intensity = ((maxOf(lowFreq, highFreq) / 65535f) * 255f).roundToInt().coerceIn(0, 255)
        try {
            val vib: Vibrator? = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (context.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
            } else {
                @Suppress("DEPRECATION")
                context.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
            }
            if (vib?.hasVibrator() == true) {
                if (intensity == 0) {
                    vib.cancel()
                } else {
                    vib.vibrate(VibrationEffect.createOneShot(45, intensity))
                }
            }
        } catch (_: Throwable) {}
    }

    // ========================================================================
    // Helpers
    // ========================================================================

    private fun deadzone(v: Float): Float = if (abs(v) < 0.1f) 0f else v

    private fun avgX(ev: MotionEvent): Float {
        var s = 0f
        for (i in 0 until ev.pointerCount) s += ev.getX(i)
        return s / ev.pointerCount.coerceAtLeast(1)
    }

    private fun avgY(ev: MotionEvent): Float {
        var s = 0f
        for (i in 0 until ev.pointerCount) s += ev.getY(i)
        return s / ev.pointerCount.coerceAtLeast(1)
    }

    private fun avgXExcluding(ev: MotionEvent, excludeIndex: Int): Float {
        var s = 0f
        var cnt = 0
        for (i in 0 until ev.pointerCount) {
            if (i != excludeIndex) {
                s += ev.getX(i)
                cnt++
            }
        }
        return if (cnt > 0) s / cnt else ev.x
    }

    private fun avgYExcluding(ev: MotionEvent, excludeIndex: Int): Float {
        var s = 0f
        var cnt = 0
        for (i in 0 until ev.pointerCount) {
            if (i != excludeIndex) {
                s += ev.getY(i)
                cnt++
            }
        }
        return if (cnt > 0) s / cnt else ev.y
    }

    private fun avgHistoricalX(ev: MotionEvent, pos: Int): Float {
        var s = 0f
        for (i in 0 until ev.pointerCount) s += ev.getHistoricalX(i, pos)
        return s / ev.pointerCount.coerceAtLeast(1)
    }

    private fun avgHistoricalY(ev: MotionEvent, pos: Int): Float {
        var s = 0f
        for (i in 0 until ev.pointerCount) s += ev.getHistoricalY(i, pos)
        return s / ev.pointerCount.coerceAtLeast(1)
    }

    private fun toNormalizedVideo(x: Float, y: Float): Pair<Float, Float> {
        val sw = surfaceWidth.coerceAtLeast(1).toFloat()
        val sh = surfaceHeight.coerceAtLeast(1).toFloat()
        return (x / sw).coerceIn(0f, 1f) to (y / sh).coerceIn(0f, 1f)
    }

    private fun toHostPixel(x: Float, y: Float): Pair<Short, Short> {
        val (u, v) = toNormalizedVideo(x, y)
        val hx = (u * streamWidth).roundToInt().coerceIn(0, streamWidth).toShort()
        val hy = (v * streamHeight).roundToInt().coerceIn(0, streamHeight).toShort()
        return hx to hy
    }

    private fun androidKeyToWinVk(kc: Int): Int {
        return when (kc) {
            in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> 0x41 + (kc - KeyEvent.KEYCODE_A)
            in KeyEvent.KEYCODE_0..KeyEvent.KEYCODE_9 -> 0x30 + (kc - KeyEvent.KEYCODE_0)
            in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> 0x70 + (kc - KeyEvent.KEYCODE_F1)
            KeyEvent.KEYCODE_DEL -> 0x08
            KeyEvent.KEYCODE_TAB -> 0x09
            KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 0x0D
            KeyEvent.KEYCODE_SHIFT_LEFT -> 0xA0
            KeyEvent.KEYCODE_SHIFT_RIGHT -> 0xA1
            KeyEvent.KEYCODE_CTRL_LEFT -> 0xA2
            KeyEvent.KEYCODE_CTRL_RIGHT -> 0xA3
            KeyEvent.KEYCODE_ALT_LEFT -> 0xA4
            KeyEvent.KEYCODE_ALT_RIGHT -> 0xA5
            KeyEvent.KEYCODE_CAPS_LOCK -> 0x14
            KeyEvent.KEYCODE_ESCAPE -> 0x1B
            KeyEvent.KEYCODE_SPACE -> 0x20
            KeyEvent.KEYCODE_PAGE_UP -> 0x21
            KeyEvent.KEYCODE_PAGE_DOWN -> 0x22
            KeyEvent.KEYCODE_MOVE_END -> 0x23
            KeyEvent.KEYCODE_MOVE_HOME -> 0x24
            KeyEvent.KEYCODE_DPAD_LEFT -> 0x25
            KeyEvent.KEYCODE_DPAD_UP -> 0x26
            KeyEvent.KEYCODE_DPAD_RIGHT -> 0x27
            KeyEvent.KEYCODE_DPAD_DOWN -> 0x28
            KeyEvent.KEYCODE_INSERT -> 0x2D
            KeyEvent.KEYCODE_FORWARD_DEL -> 0x2E
            KeyEvent.KEYCODE_META_LEFT -> 0x5B
            KeyEvent.KEYCODE_META_RIGHT -> 0x5C
            KeyEvent.KEYCODE_SEMICOLON -> 0xBA
            KeyEvent.KEYCODE_EQUALS -> 0xBB
            KeyEvent.KEYCODE_COMMA -> 0xBC
            KeyEvent.KEYCODE_MINUS -> 0xBD
            KeyEvent.KEYCODE_PERIOD -> 0xBE
            KeyEvent.KEYCODE_SLASH -> 0xBF
            KeyEvent.KEYCODE_GRAVE -> 0xC0
            KeyEvent.KEYCODE_LEFT_BRACKET -> 0xDB
            KeyEvent.KEYCODE_BACKSLASH -> 0xDC
            KeyEvent.KEYCODE_RIGHT_BRACKET -> 0xDD
            KeyEvent.KEYCODE_APOSTROPHE -> 0xDE
            else -> 0
        }
    }
}
