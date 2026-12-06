package com.iremote.android

import android.app.GameManager
import android.app.GameState
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.pm.ActivityInfo
import android.content.res.Configuration
import android.graphics.Rect
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.os.SystemClock
import android.text.InputType
import android.view.Gravity
import android.view.InputDevice
import android.view.KeyEvent
import android.view.MotionEvent
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.view.View
import android.view.WindowManager
import android.view.inputmethod.BaseInputConnection
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputConnection
import android.view.inputmethod.InputMethodManager
import android.widget.FrameLayout
import androidx.activity.ComponentActivity
import androidx.activity.OnBackPressedCallback
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectHorizontalDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.VolumeOff
import androidx.compose.material.icons.automirrored.rounded.VolumeUp
import androidx.compose.material.icons.rounded.*
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.Shadow
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.ComposeView
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.roundToInt
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import androidx.lifecycle.lifecycleScope
import com.iremote.android.core.NativeCore
import com.iremote.android.data.AppRepository
import com.iremote.android.data.ClientPrefs
import com.iremote.android.stream.DisplayRefreshController
import com.iremote.android.stream.HudTelemetry
import com.iremote.android.stream.InputController
import com.iremote.android.stream.StreamSessionController
import com.iremote.android.ui.Strings
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.security.MessageDigest
import java.util.Locale

class StreamActivity : ComponentActivity(), SurfaceHolder.Callback {

    private lateinit var repo: AppRepository
    private lateinit var prefs: ClientPrefs
    private lateinit var inputController: InputController
    private lateinit var refreshController: DisplayRefreshController
    private lateinit var rootLayout: FrameLayout
    private lateinit var surfaceView: SurfaceView
    private lateinit var hiddenImeView: RemoteImeView
    private var wifiLowLatencyLock: WifiManager.WifiLock? = null
    private var clipboardManager: ClipboardManager? = null
    @Volatile private var lastClipSha256: String? = null
    @Volatile private var suppressClipListenerUntilMs: Long = 0L
    private var clipListenerRegistered = false
    private var myRumbleCallback: ((Int, Int, Int) -> Unit)? = null
    private var myVideoSizeCallback: ((Int, Int, Int) -> Unit)? = null
    private var myRemoteClipboardCallback: ((String) -> Unit)? = null
    private var myHdrModeCallback: ((Boolean) -> Unit)? = null
    private val clipChangedListener = ClipboardManager.OnPrimaryClipChangedListener {
        if (SystemClock.uptimeMillis() < suppressClipListenerUntilMs) return@OnPrimaryClipChangedListener
        pushLocalClipboardIfChanged()
    }

    private var connectionStarted = false
    private var imeWasVisible = false
    private var currentVideoWidth = 1920
    private var currentVideoHeight = 1080
    private var currentStreamFps = 60

    private var showHudState = mutableStateOf(false)
    private var audioEnabledState = mutableStateOf(true)
    private var trackpadModeState = mutableStateOf(true)
    private var gameModeState = mutableStateOf(false)
    private var rotationModeState = mutableStateOf("landscape")
    private var sessionBitrateState = mutableStateOf(20)
    private var connectingState = mutableStateOf(true)
    private var errorTextState = mutableStateOf<String?>(null)
    private var keyboardBarOpen = mutableStateOf(false)
    private var sessionToastState = mutableStateOf<String?>(null)
    private var sessionToastSeq = 0

    private val effectiveFramePacing: Boolean
        get() = if (prefs.gameMode) false else prefs.framePacing

    private val effectiveAbsoluteMouse: Boolean
        get() = if (prefs.gameMode) false else prefs.absoluteMouse

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        repo = AppRepository(applicationContext)
        val resumingSession = StreamSessionController.activeSession.value != null &&
            StreamSessionController.pendingConnect == null
        val basePrefs = StreamSessionController.pendingConnect?.prefs ?: repo.loadPrefs()
        prefs = if (resumingSession) {
            basePrefs.copy(
                gameMode = StreamSessionController.sessionGameMode,
                touchTrackpad = StreamSessionController.sessionTrackpadMode
            )
        } else {
            basePrefs
        }
        inputController = InputController(applicationContext, prefs)

        showHudState.value = if (resumingSession) StreamSessionController.sessionShowHud else prefs.showConnectionQuality
        audioEnabledState.value = if (resumingSession) {
            StreamSessionController.isSessionAudioEnabled(prefs.enableAudio)
        } else {
            prefs.enableAudio
        }
        trackpadModeState.value = prefs.touchTrackpad
        gameModeState.value = prefs.gameMode
        sessionBitrateState.value = if (resumingSession) {
            StreamSessionController.sessionBitrateMbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS)
        } else {
            prefs.bitrateMbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS)
        }
        // Stream Toolbar is 100% session-ephemeral and decoupled from Settings (exiting stream resets all toolbar changes).
        val initialStreamRot = if (resumingSession) {
            StreamSessionController.sessionRotationMode
        } else {
            if (prefs.screenRotation == "portrait") "portrait" else "landscape"
        }
        StreamSessionController.sessionRotationMode = initialStreamRot
        rotationModeState.value = initialStreamRot
        applyScreenRotation(initialStreamRot)

        if (prefs.keepAwake) {
            window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
        enterImmersiveFullscreen()

        refreshController = DisplayRefreshController(this) { activeHz ->
            inputController.displayRefreshHz = activeHz
            StreamSessionController.updateDisplayRefreshHz(activeHz)
        }
        refreshController.start()

        // Root FrameLayout: Zero-copy GPU SurfaceView + hidden IME EditText + borderless Compose HUD/Toolbar overlay
        rootLayout = FrameLayout(this).apply {
            setBackgroundColor(android.graphics.Color.BLACK)
            addOnLayoutChangeListener { _, left, top, right, bottom, oldLeft, oldTop, oldRight, oldBottom ->
                if ((right - left) != (oldRight - oldLeft) || (bottom - top) != (oldBottom - oldTop)) {
                    post {
                        resizeSurfaceToAspect(currentVideoWidth, currentVideoHeight)
                        applyGameModeEdgeExclusion()
                    }
                }
            }
        }

        surfaceView = object : SurfaceView(this) {
            override fun onAttachedToWindow() {
                super.onAttachedToWindow()
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                    try {
                        requestUnbufferedDispatch(InputDevice.SOURCE_ANY)
                    } catch (_: Throwable) {}
                }
            }

            override fun onTouchEvent(event: MotionEvent): Boolean {
                if (event.actionMasked == MotionEvent.ACTION_DOWN) {
                    try {
                        requestUnbufferedDispatch(event)
                    } catch (_: Throwable) {}
                    if (event.pointerCount > 0 && event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) {
                        maybeCaptureMousePointer()
                    }
                }
                return inputController.onTouchEvent(event)
            }

            override fun onHoverEvent(event: MotionEvent): Boolean {
                if (event.pointerCount > 0 && event.getToolType(0) == MotionEvent.TOOL_TYPE_MOUSE) {
                    maybeCaptureMousePointer()
                }
                return inputController.onHoverEvent(event)
            }

            override fun onGenericMotionEvent(event: MotionEvent): Boolean {
                return inputController.onGenericMotionEvent(event)
            }

            override fun onCapturedPointerEvent(event: MotionEvent): Boolean {
                return inputController.onCapturedPointerEvent(event)
            }
        }.apply {
            isFocusable = true
            isFocusableInTouchMode = true
            holder.addCallback(this@StreamActivity)
            setOnCapturedPointerListener { _, ev -> inputController.onCapturedPointerEvent(ev) }
        }

        val surfParams = FrameLayout.LayoutParams(
            FrameLayout.LayoutParams.MATCH_PARENT,
            FrameLayout.LayoutParams.MATCH_PARENT,
            Gravity.CENTER
        )
        rootLayout.addView(surfaceView, surfParams)

        // Dedicated IME bridge view using BaseInputConnection live-diff mirroring so English,
        // numbers, Backspace, Enter, Emoji, and Vietnamese Telex/VNI work reliably across all keyboards.
        val imePx = (4f * resources.displayMetrics.density).toInt().coerceAtLeast(4)
        hiddenImeView = RemoteImeView(this, inputController).apply {
            layoutParams = FrameLayout.LayoutParams(imePx, imePx)
            alpha = 0.01f
        }
        rootLayout.addView(hiddenImeView)

        // Keep keyboardBarOpen synced with real Android IME visibility (including keyboard hide button / gesture back)
        ViewCompat.setOnApplyWindowInsetsListener(rootLayout) { v, insets ->
            val imeVisible = insets.isVisible(WindowInsetsCompat.Type.ime())
            if (imeVisible) {
                imeWasVisible = true
                keyboardBarOpen.value = true
                releaseMousePointerCapture()
            } else if (imeWasVisible) {
                imeWasVisible = false
                if (keyboardBarOpen.value) {
                    keyboardBarOpen.value = false
                    hiddenImeView.resetComposing()
                    surfaceView.requestFocus()
                    enterImmersiveFullscreen()
                }
            }
            ViewCompat.onApplyWindowInsets(v, insets)
        }

        // Borderless Compose Overlay for 2-Line HUD, Loading/Error State, and Apple-Notch Stream Toolbar
        val overlay = ComposeView(this).apply {
            setContent {
                val activeSession by StreamSessionController.activeSession.collectAsStateWithLifecycle()
                val hud by StreamSessionController.hudTelemetry.collectAsStateWithLifecycle()
                val hostMetrics by StreamSessionController.hostMetrics.collectAsStateWithLifecycle()
                val stage by StreamSessionController.stageMessage.collectAsStateWithLifecycle()
                val showHud by showHudState
                val audioEnabled by audioEnabledState
                val isTrackpad by trackpadModeState
                val isGameMode by gameModeState
                val rotationMode by rotationModeState
                val sessionBitrate by sessionBitrateState
                val isConnecting by connectingState
                val errMsg by errorTextState
                val kbOpen by keyboardBarOpen
                val sessionToast by sessionToastState

                StreamOverlayUi(
                    lang = prefs.language,
                    isRelay = activeSession?.isRelay ?: false,
                    hud = hud,
                    hostCpuPct = hostMetrics.first,
                    hostRamPct = hostMetrics.second,
                    showHud = showHud,
                    audioEnabled = audioEnabled,
                    isTrackpad = isTrackpad,
                    isGameMode = isGameMode,
                    sessionBitrateMbps = sessionBitrate,
                    rotationMode = rotationMode,
                    isConnecting = isConnecting,
                    stageText = stage,
                    errorMessage = errMsg,
                    kbExtrasVisible = kbOpen,
                    toastText = sessionToast,
                    onToggleKeyboard = {
                        toggleSoftKeyboard()
                        val on = keyboardBarOpen.value
                        showSessionToast(Strings.tr(prefs.language, if (on) "kbdToastOn" else "kbdToastOff"))
                    },
                    onToggleTrackpad = {
                        // Session-only: never writes back to Settings
                        val next = !trackpadModeState.value
                        trackpadModeState.value = next
                        StreamSessionController.sessionTrackpadMode = next
                        prefs = prefs.copy(touchTrackpad = next)
                        inputController.prefs = prefs
                        inputController.resetInputState()
                        showSessionToast(if (next) Strings.tr(prefs.language, "trackpadBtn") else Strings.tr(prefs.language, "touchBtn"))
                    },
                    onToggleGameMode = { toggleGameModeLive() },
                    onApplyBitrate = { mbps ->
                        val prevMbps = sessionBitrateState.value
                        val clamped = mbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS)
                        sessionBitrateState.value = clamped
                        StreamSessionController.sessionBitrateMbps = clamped
                        showSessionToast("Bitrate: $clamped Mbps")
                        StreamSessionController.applySessionBitrate(clamped) { ok, err ->
                            if (!ok) {
                                runOnUiThread {
                                    sessionBitrateState.value = prevMbps
                                    StreamSessionController.sessionBitrateMbps = prevMbps
                                    if (!err.isNullOrBlank()) {
                                        showSessionToast(Strings.localizeError(prefs.language, err))
                                    }
                                }
                            }
                        }
                    },
                    onCycleRotation = {
                        // Session-only Landscape <-> Portrait toggle; completely decoupled from Settings
                        val next = if (rotationModeState.value == "portrait") "landscape" else "portrait"
                        rotationModeState.value = next
                        StreamSessionController.sessionRotationMode = next
                        applyScreenRotation(next)
                        showSessionToast(
                            if (next == "portrait") Strings.tr(prefs.language, "rotPortrait")
                            else Strings.tr(prefs.language, "rotLandscape")
                        )
                    },
                    onToggleAudio = {
                        // Session-only Audio mute/unmute toggle; completely decoupled from Settings
                        val next = !audioEnabledState.value
                        audioEnabledState.value = next
                        StreamSessionController.setSessionAudioEnabled(next)
                        showSessionToast(Strings.tr(prefs.language, if (next) "audioToastOn" else "audioToastOff"))
                    },
                    onGatherWindows = {
                        StreamSessionController.gatherHostWindows { moved ->
                            runOnUiThread {
                                showSessionToast(
                                    Strings.tr(
                                        prefs.language,
                                        if (moved >= 0) "gatherToastOk" else "gatherToastErr"
                                    )
                                )
                            }
                        }
                    },
                    onToggleHud = {
                        // Session-only HUD toggle; never writes back to Settings
                        val next = !showHudState.value
                        showHudState.value = next
                        StreamSessionController.sessionShowHud = next
                        showSessionToast(Strings.tr(prefs.language, if (next) "hudToastOn" else "hudToastOff"))
                    },
                    onSendQuickKey = { vk, mods -> inputController.sendQuickWinKey(vk, mods) },
                    onDisconnect = { endStreamAndClose() }
                )
            }
        }
        rootLayout.addView(
            overlay,
            FrameLayout.LayoutParams(
                FrameLayout.LayoutParams.MATCH_PARENT,
                FrameLayout.LayoutParams.MATCH_PARENT
            )
        )

        setContentView(rootLayout)

        val rumbleCb: (Int, Int, Int) -> Unit = { c, lo, hi ->
            inputController.triggerRumble(c, lo, hi)
        }
        myRumbleCallback = rumbleCb
        StreamSessionController.onRumbleCallback = rumbleCb
        clipboardManager = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        if (prefs.clipboardSync) {
            seedInitialClipboardHash()
            val clipCb: (String) -> Unit = { text ->
                applyRemoteClipboardText(text)
            }
            myRemoteClipboardCallback = clipCb
            StreamSessionController.onRemoteClipboardText = clipCb
        } else {
            myRemoteClipboardCallback = null
            StreamSessionController.onRemoteClipboardText = null
        }
        val videoSizeCb: (Int, Int, Int) -> Unit = { w, h, fps ->
            runOnUiThread {
                currentVideoWidth = w
                currentVideoHeight = h
                currentStreamFps = fps.coerceIn(30, 240)
                resizeSurfaceToAspect(w, h)
                refreshController.applyForStream(
                    surfaceView.holder.surface,
                    currentStreamFps,
                    effectiveFramePacing,
                    prefs.gameMode
                )
            }
        }
        myVideoSizeCallback = videoSizeCb
        StreamSessionController.onVideoSizeChanged = videoSizeCb
        val hdrCb: (Boolean) -> Unit = { hdrOn ->
            runOnUiThread { applyWindowHdrMode(hdrOn) }
        }
        myHdrModeCallback = hdrCb
        StreamSessionController.onHdrModeChanged = hdrCb

        lifecycleScope.launch {
            StreamSessionController.streamEndedEvents.collect { reason ->
                if (!isFinishing) {
                    if (!reason.isNullOrBlank()) {
                        errorTextState.value = Strings.localizeError(prefs.language, reason)
                        connectingState.value = false
                    } else {
                        finish()
                    }
                }
            }
        }

        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (keyboardBarOpen.value) {
                    hideSoftKeyboard()
                } else {
                    endStreamAndClose()
                }
            }
        })
    }

    private fun applyScreenRotation(mode: String) {
        val target = if (mode == "portrait") {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
        } else {
            ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
        }
        if (requestedOrientation != target) {
            requestedOrientation = target
        }
    }

    private fun applyWindowHdrMode(hdrOn: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.O) return
        try {
            val target = if (hdrOn) ActivityInfo.COLOR_MODE_HDR else ActivityInfo.COLOR_MODE_DEFAULT
            if (window.colorMode != target) {
                window.colorMode = target
            }
        } catch (_: Throwable) {}
    }

    private fun acquireStreamWifiLock() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        if (wifiLowLatencyLock?.isHeld == true) return
        try {
            val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
            val lock = wm.createWifiLock(WifiManager.WIFI_MODE_FULL_LOW_LATENCY, "iRemote:StreamWifi")
            lock.setReferenceCounted(false)
            lock.acquire()
            wifiLowLatencyLock = lock
        } catch (_: Throwable) {
            wifiLowLatencyLock = null
        }
    }

    private fun releaseStreamWifiLock() {
        try {
            val lock = wifiLowLatencyLock
            wifiLowLatencyLock = null
            if (lock != null && lock.isHeld) {
                lock.release()
            }
        } catch (_: Throwable) {}
    }

    private fun applyGameModeState(active: Boolean) {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        try {
            val gm = getSystemService(GameManager::class.java) ?: return
            val mode = if (active && prefs.gameMode) {
                GameState.MODE_GAMEPLAY_UNINTERRUPTIBLE
            } else {
                GameState.MODE_NONE
            }
            gm.setGameState(GameState(false, mode))
        } catch (_: Throwable) {}
    }

    private fun applyGameModeEdgeExclusion() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.Q) return
        if (!this::rootLayout.isInitialized) return
        try {
            if (!prefs.gameMode) {
                rootLayout.systemGestureExclusionRects = emptyList()
                return
            }
            val w = rootLayout.width
            val h = rootLayout.height
            if (w <= 0 || h <= 0) return
            val density = resources.displayMetrics.density.coerceAtLeast(1f)
            // Android limits gesture exclusion to 200dp per vertical edge; protect center 180dp gameplay band
            val bandH = (180f * density).toInt().coerceAtMost(h)
            val edgeW = (48f * density).toInt().coerceAtMost(w / 4)
            val top = ((h - bandH) / 2).coerceAtLeast(0)
            val bottom = (top + bandH).coerceAtMost(h)
            rootLayout.systemGestureExclusionRects = listOf(
                Rect(0, top, edgeW, bottom),
                Rect((w - edgeW).coerceAtLeast(0), top, w, bottom)
            )
        } catch (_: Throwable) {}
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        enterImmersiveFullscreen()
        rootLayout.post {
            resizeSurfaceToAspect(currentVideoWidth, currentVideoHeight)
            applyGameModeEdgeExclusion()
            refreshController.applyForStream(
                surfaceView.holder.surface,
                currentStreamFps,
                effectiveFramePacing,
                prefs.gameMode
            )
        }
    }

    override fun surfaceCreated(holder: SurfaceHolder) {
        StreamSessionController.attachSurface(holder.surface)
        refreshController.applyForStream(holder.surface, currentStreamFps, effectiveFramePacing, prefs.gameMode)
        if (!connectionStarted) {
            connectionStarted = true
            val existing = StreamSessionController.activeSession.value
            if (existing != null && StreamSessionController.pendingConnect == null) {
                connectingState.value = false
                currentVideoWidth = existing.width
                currentVideoHeight = existing.height
                currentStreamFps = existing.fps.coerceIn(30, 240)
                resizeSurfaceToAspect(existing.width, existing.height)
                refreshController.applyForStream(holder.surface, currentStreamFps, effectiveFramePacing, prefs.gameMode)
                inputController.notifyForceGamepadOneIfNeeded()
                NativeCore.nRequestIdr()
            } else {
                connectingState.value = true
                StreamSessionController.startPendingConnection(
                    context = applicationContext,
                    repo = repo,
                    onConnected = { info ->
                        runOnUiThread {
                            if (isFinishing || isDestroyed) return@runOnUiThread
                            connectingState.value = false
                            currentVideoWidth = info.width
                            currentVideoHeight = info.height
                            currentStreamFps = info.fps.coerceIn(30, 240)
                            resizeSurfaceToAspect(info.width, info.height)
                            val curSurf = surfaceView.holder.surface
                            if (curSurf != null && curSurf.isValid) {
                                StreamSessionController.attachSurface(curSurf)
                                NativeCore.nRequestIdr()
                            }
                            refreshController.applyForStream(
                                curSurf,
                                currentStreamFps,
                                effectiveFramePacing,
                                prefs.gameMode
                            )
                            inputController.notifyForceGamepadOneIfNeeded()
                        }
                    },
                    onError = { err, _ ->
                        runOnUiThread {
                            connectingState.value = false
                            errorTextState.value = Strings.localizeError(prefs.language, err)
                        }
                    }
                )
            }
        } else if (StreamSessionController.activeSession.value != null) {
            // Returning from background/lock screen with a recreated Surface: request an immediate IDR
            // plus one fallback IDR 250 ms later so MediaCodec never stalls on a black screen.
            NativeCore.nRequestIdr()
            lifecycleScope.launch {
                delay(250L)
                if (!isFinishing && !isDestroyed && StreamSessionController.activeSession.value != null) {
                    try { NativeCore.nRequestIdr() } catch (_: Throwable) {}
                }
            }
        }
    }

    override fun surfaceChanged(holder: SurfaceHolder, format: Int, width: Int, height: Int) {
        inputController.surfaceWidth = width.coerceAtLeast(1)
        inputController.surfaceHeight = height.coerceAtLeast(1)
        StreamSessionController.attachSurface(holder.surface)
        refreshController.applyForStream(holder.surface, currentStreamFps, effectiveFramePacing, prefs.gameMode)
    }

    override fun surfaceDestroyed(holder: SurfaceHolder) {
        inputController.stopScrollInertia()
        StreamSessionController.attachSurface(null)
    }

    private fun resizeSurfaceToAspect(videoW: Int, videoH: Int) {
        if (videoW <= 0 || videoH <= 0) return
        inputController.streamWidth = videoW
        inputController.streamHeight = videoH

        val parent = surfaceView.parent as? View ?: return
        val pw = parent.width
        val ph = parent.height
        if (pw <= 0 || ph <= 0) return

        val videoAspect = videoW.toDouble() / videoH.toDouble()
        val viewAspect = pw.toDouble() / ph.toDouble()
        val lp = surfaceView.layoutParams as FrameLayout.LayoutParams
        val targetW: Int
        val targetH: Int
        if (viewAspect > videoAspect) {
            targetH = ph
            targetW = (ph * videoAspect).toInt().coerceAtLeast(1)
        } else {
            targetW = pw
            targetH = (pw / videoAspect).toInt().coerceAtLeast(1)
        }
        if (lp.width != targetW || lp.height != targetH) {
            lp.width = targetW
            lp.height = targetH
            surfaceView.layoutParams = lp
        }
        inputController.surfaceWidth = targetW
        inputController.surfaceHeight = targetH
    }

    private fun showSessionToast(msg: String) {
        val seq = ++sessionToastSeq
        sessionToastState.value = msg
        lifecycleScope.launch {
            delay(1550L)
            if (sessionToastSeq == seq) {
                sessionToastState.value = null
            }
        }
    }

    private fun toggleGameModeLive() {
        // Session-only Game Mode toggle: never mutates persistent Settings!
        val next = !gameModeState.value
        gameModeState.value = next
        StreamSessionController.sessionGameMode = next
        val updated = prefs.copy(gameMode = next)
        prefs = updated
        inputController.prefs = updated
        inputController.resetInputState()
        StreamSessionController.updateFramePacing(effectiveFramePacing)
        if (next) {
            acquireStreamWifiLock()
            applyGameModeState(true)
            inputController.notifyForceGamepadOneIfNeeded()
            if (hasPhysicalMouseConnected()) {
                maybeCaptureMousePointer()
            }
        } else {
            applyGameModeState(false)
            if (effectiveAbsoluteMouse) {
                releaseMousePointerCapture()
            }
        }
        applyGameModeEdgeExclusion()
        refreshController.applyForStream(
            surfaceView.holder.surface,
            currentStreamFps,
            effectiveFramePacing,
            prefs.gameMode
        )
        showSessionToast(Strings.tr(prefs.language, if (next) "gameModeToastOn" else "gameModeToastOff"))
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK && event.action == KeyEvent.ACTION_UP) {
            onBackPressedDispatcher.onBackPressed()
            return true
        }
        // Always route Gamepad keys regardless of soft keyboard state
        if (inputController.isGamepadEvent(event) && inputController.onKeyEvent(event)) {
            return true
        }
        // Forward hardware keyboard, adb keyevent, and direct KeyEvents directly to the Host PC
        // (soft keyboard InputConnection.sendKeyEvent does NOT call super.sendKeyEvent, so zero duplicates).
        if (inputController.onKeyEvent(event)) {
            if (event.action == KeyEvent.ACTION_DOWN && this::hiddenImeView.isInitialized) {
                hiddenImeView.resetComposing()
            }
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    override fun onGenericMotionEvent(event: MotionEvent): Boolean {
        if (inputController.onGenericMotionEvent(event)) return true
        return super.onGenericMotionEvent(event)
    }

    override fun onWindowFocusChanged(hasFocus: Boolean) {
        super.onWindowFocusChanged(hasFocus)
        if (hasFocus) {
            enterImmersiveFullscreen()
            applyGameModeEdgeExclusion()
            refreshController.applyForStream(
                surfaceView.holder.surface,
                currentStreamFps,
                effectiveFramePacing,
                prefs.gameMode
            )
            if (hasPhysicalMouseConnected()) {
                maybeCaptureMousePointer()
            }
            pushLocalClipboardIfChanged()
        } else {
            releaseMousePointerCapture()
        }
    }

    private fun hasPhysicalMouseConnected(): Boolean {
        return try {
            InputDevice.getDeviceIds().any { id ->
                val dev = InputDevice.getDevice(id)
                dev != null && !dev.isVirtual &&
                    (dev.sources and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE
            }
        } catch (_: Throwable) {
            false
        }
    }

    private fun maybeCaptureMousePointer() {
        if (effectiveAbsoluteMouse || keyboardBarOpen.value || connectingState.value || errorTextState.value != null) {
            return
        }
        if (!hasWindowFocus()) return
        try {
            if (!surfaceView.hasFocus()) surfaceView.requestFocus()
            if (!surfaceView.hasPointerCapture()) {
                surfaceView.requestPointerCapture()
            }
        } catch (_: Throwable) {}
    }

    private fun releaseMousePointerCapture() {
        try {
            if (this::surfaceView.isInitialized && surfaceView.hasPointerCapture()) {
                surfaceView.releasePointerCapture()
            }
        } catch (_: Throwable) {}
    }

    private fun enterImmersiveFullscreen() {
        WindowCompat.setDecorFitsSystemWindows(window, false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isNavigationBarContrastEnforced = false
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                @Suppress("DEPRECATION")
                window.isStatusBarContrastEnforced = false
            }
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val lp = window.attributes
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
            window.attributes = lp
        } else if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            val lp = window.attributes
            lp.layoutInDisplayCutoutMode = WindowManager.LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_SHORT_EDGES
            window.attributes = lp
        }
        val controller = WindowInsetsControllerCompat(window, window.decorView)
        controller.hide(WindowInsetsCompat.Type.systemBars())
        controller.systemBarsBehavior =
            WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
    }

    private fun toggleSoftKeyboard() {
        if (keyboardBarOpen.value) {
            hideSoftKeyboard()
        } else {
            showSoftKeyboard()
        }
    }

    private fun showSoftKeyboard() {
        releaseMousePointerCapture()
        keyboardBarOpen.value = true
        hiddenImeView.resetComposing()
        hiddenImeView.post {
            hiddenImeView.requestFocus()
            val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            if (imm != null) {
                imm.restartInput(hiddenImeView)
                val shown = imm.showSoftInput(hiddenImeView, InputMethodManager.SHOW_IMPLICIT)
                if (!shown) {
                    WindowInsetsControllerCompat(window, hiddenImeView).show(WindowInsetsCompat.Type.ime())
                }
            } else {
                WindowInsetsControllerCompat(window, hiddenImeView).show(WindowInsetsCompat.Type.ime())
            }
        }
    }

    private fun hideSoftKeyboard() {
        hiddenImeView.resetComposing()
        keyboardBarOpen.value = false
        imeWasVisible = false
        val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
        imm?.hideSoftInputFromWindow(hiddenImeView.windowToken, 0)
        WindowInsetsControllerCompat(window, hiddenImeView).hide(WindowInsetsCompat.Type.ime())
        surfaceView.requestFocus()
        enterImmersiveFullscreen()
    }

    private fun sha256Text(text: String): String {
        val digest = MessageDigest.getInstance("SHA-256").digest(text.toByteArray(Charsets.UTF_8))
        return digest.joinToString("") { "%02x".format(it) }
    }

    private fun readLocalClipboardText(): String? {
        return try {
            val cm = clipboardManager ?: return null
            val clip = cm.primaryClip ?: return null
            if (clip.itemCount <= 0) return null
            clip.getItemAt(0).coerceToText(this)?.toString()
        } catch (_: Throwable) {
            null
        }
    }

    private fun seedInitialClipboardHash() {
        val current = readLocalClipboardText()
        if (current.isNullOrEmpty() || current.length > 240 * 1024) return
        lifecycleScope.launch(Dispatchers.Default) {
            if (current.toByteArray(Charsets.UTF_8).size <= 240 * 1024) {
                lastClipSha256 = sha256Text(current)
            }
        }
    }

    private fun applyRemoteClipboardText(text: String) {
        if (!prefs.clipboardSync || text.isEmpty() || text.length > 240 * 1024) return
        lifecycleScope.launch(Dispatchers.Default) {
            if (text.toByteArray(Charsets.UTF_8).size > 240 * 1024) return@launch
            val h = sha256Text(text)
            if (h == lastClipSha256) return@launch
            lastClipSha256 = h
            withContext(Dispatchers.Main) {
                val cm = clipboardManager ?: return@withContext
                suppressClipListenerUntilMs = SystemClock.uptimeMillis() + 600L
                try {
                    cm.setPrimaryClip(ClipData.newPlainText("iRemote", text))
                } catch (_: Throwable) {}
            }
        }
    }

    private fun pushLocalClipboardIfChanged() {
        if (!prefs.clipboardSync) return
        if (StreamSessionController.activeSession.value == null || connectingState.value) return
        val text = readLocalClipboardText() ?: return
        if (text.isEmpty() || text.length > 240 * 1024) return
        lifecycleScope.launch(Dispatchers.Default) {
            if (text.toByteArray(Charsets.UTF_8).size > 240 * 1024) return@launch
            val h = sha256Text(text)
            if (h == lastClipSha256) return@launch
            lastClipSha256 = h
            withContext(Dispatchers.IO) {
                try {
                    NativeCore.nSendClipboardText(text)
                } catch (_: Throwable) {}
            }
        }
    }

    private fun clearOwnedSessionCallbacks() {
        if (myRumbleCallback != null && StreamSessionController.onRumbleCallback === myRumbleCallback) {
            StreamSessionController.onRumbleCallback = null
        }
        if (myVideoSizeCallback != null && StreamSessionController.onVideoSizeChanged === myVideoSizeCallback) {
            StreamSessionController.onVideoSizeChanged = null
        }
        if (myRemoteClipboardCallback != null && StreamSessionController.onRemoteClipboardText === myRemoteClipboardCallback) {
            StreamSessionController.onRemoteClipboardText = null
        }
        if (myHdrModeCallback != null && StreamSessionController.onHdrModeChanged === myHdrModeCallback) {
            StreamSessionController.onHdrModeChanged = null
        }
        applyWindowHdrMode(false)
    }

    private fun registerClipListener() {
        if (!prefs.clipboardSync || clipListenerRegistered) return
        try {
            clipboardManager?.addPrimaryClipChangedListener(clipChangedListener)
            clipListenerRegistered = true
        } catch (_: Throwable) {}
    }

    private fun unregisterClipListener() {
        if (!clipListenerRegistered) return
        clipListenerRegistered = false
        try {
            clipboardManager?.removePrimaryClipChangedListener(clipChangedListener)
        } catch (_: Throwable) {}
    }

    private fun endStreamAndClose() {
        unregisterClipListener()
        releaseStreamWifiLock()
        applyGameModeState(false)
        inputController.resetInputState()
        clearOwnedSessionCallbacks()
        StreamSessionController.disconnect()
        finish()
    }

    override fun onResume() {
        super.onResume()
        registerClipListener()
        acquireStreamWifiLock()
        if (prefs.gameMode) {
            applyGameModeState(true)
            applyGameModeEdgeExclusion()
        }
    }

    override fun onPause() {
        unregisterClipListener()
        releaseStreamWifiLock()
        applyGameModeState(false)
        inputController.stopScrollInertia()
        super.onPause()
    }

    override fun onStop() {
        super.onStop()
        // If user leaves the app while handshake is still in progress, abort cleanly instead of
        // letting onConnected finish against a destroyed Surface (prevents black-screen stall).
        if (connectingState.value && !isChangingConfigurations && !isFinishing) {
            endStreamAndClose()
        }
    }

    override fun onDestroy() {
        unregisterClipListener()
        releaseStreamWifiLock()
        applyGameModeState(false)
        refreshController.stop()
        inputController.resetInputState()
        clearOwnedSessionCallbacks()
        if (isFinishing) {
            StreamSessionController.disconnect()
        }
        super.onDestroy()
    }
}

@Composable
private fun StreamOverlayUi(
    lang: String,
    isRelay: Boolean,
    hud: HudTelemetry,
    hostCpuPct: Int,
    hostRamPct: Int,
    showHud: Boolean,
    audioEnabled: Boolean,
    isTrackpad: Boolean,
    isGameMode: Boolean,
    sessionBitrateMbps: Int,
    rotationMode: String,
    isConnecting: Boolean,
    stageText: String,
    errorMessage: String?,
    kbExtrasVisible: Boolean,
    toastText: String?,
    onToggleKeyboard: () -> Unit,
    onToggleTrackpad: () -> Unit,
    onToggleGameMode: () -> Unit,
    onApplyBitrate: (Int) -> Unit,
    onCycleRotation: () -> Unit,
    onToggleAudio: () -> Unit,
    onGatherWindows: () -> Unit,
    onToggleHud: () -> Unit,
    onSendQuickKey: (Int, Byte) -> Unit,
    onDisconnect: () -> Unit
) {
    var toolbarExpanded by remember { mutableStateOf(false) }
    var bitratePanelOpen by remember { mutableStateOf(false) }
    var isDraggingSlider by remember { mutableStateOf(false) }
    var toolbarTick by remember { mutableIntStateOf(0) }
    var draftBitrate by remember {
        mutableIntStateOf(sessionBitrateMbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS))
    }

    LaunchedEffect(sessionBitrateMbps) {
        draftBitrate = sessionBitrateMbps.coerceIn(AppRepository.MIN_BITRATE_MBPS, AppRepository.MAX_BITRATE_MBPS)
    }

    // Auto-collapse toolbar 4.5s after last interaction (paused while dragging bitrate slider)
    LaunchedEffect(toolbarExpanded, toolbarTick, isDraggingSlider) {
        if (toolbarExpanded && !isDraggingSlider) {
            delay(4500L)
            toolbarExpanded = false
            bitratePanelOpen = false
        }
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .windowInsetsPadding(WindowInsets.displayCutout)
    ) {
        // 2-Row Connection Quality HUD (visible ONLY when toolbar is collapsed)
        if (showHud && !toolbarExpanded && !isConnecting && errorMessage == null) {
            val routeColor = if (isRelay) Color(0xFFFDE047) else Color(0xFF4ADE80)
            val routeGlow = if (isRelay) Color(0xFFF59E0B) else Color(0xFF10B981)
            val routeLabel = if (isRelay) "Relay" else "Direct"
            val pingColor = when {
                hud.rttMs >= 100 -> Color(0xFFFF5C7A)
                hud.rttMs >= 40 -> Color(0xFFFDE047)
                else -> Color(0xFF4ADE80)
            }
            val pingGlow = when {
                hud.rttMs >= 100 -> Color(0xFFFF183E)
                hud.rttMs >= 40 -> Color(0xFFF59E0B)
                else -> Color(0xFF10B981)
            }
            // Borderless 30% dark glass background (44% warm tint when poorNet)
            val hudBg = if (hud.poorNet) Color(0x702C180E) else Color(0x4D080C16)
            val cpuColor = when {
                hostCpuPct >= 90 -> Color(0xFFFF5C7A)
                hostCpuPct >= 70 -> Color(0xFFFB923C)
                else -> Color(0xFF67E8F9)
            }
            val cpuGlow = when {
                hostCpuPct >= 90 -> Color(0xFFFF183E)
                hostCpuPct >= 70 -> Color(0xFFF97316)
                else -> Color(0xFF06B6D4)
            }
            val ramColor = when {
                hostRamPct >= 90 -> Color(0xFFFF5C7A)
                hostRamPct >= 70 -> Color(0xFFFB923C)
                else -> Color(0xFFE9D5FF)
            }
            val ramGlow = when {
                hostRamPct >= 90 -> Color(0xFFFF183E)
                hostRamPct >= 70 -> Color(0xFFF97316)
                else -> Color(0xFFA855F7)
            }
            val darkHalo = Shadow(color = Color(0xF2000000), offset = Offset(0f, 1.2f), blurRadius = 3.5f)
            val cpuNeon = Shadow(color = cpuGlow.copy(alpha = 0.95f), offset = Offset.Zero, blurRadius = 12f)
            val ramNeon = Shadow(color = ramGlow.copy(alpha = 0.95f), offset = Offset.Zero, blurRadius = 12f)
            val routeNeon = Shadow(color = routeGlow.copy(alpha = 0.95f), offset = Offset.Zero, blurRadius = 11f)
            val pingNeon = Shadow(color = pingGlow.copy(alpha = 0.95f), offset = Offset.Zero, blurRadius = 11f)

            val sepStyle = SpanStyle(color = Color(0xFFD4DEEC), shadow = darkHalo)
            val bracketStyle = SpanStyle(color = Color(0xFFDCE6F2), shadow = darkHalo)
            val labelStyle = SpanStyle(color = Color(0xFFE8F0FA), shadow = darkHalo)
            val mainStyle = SpanStyle(color = Color.White, fontWeight = FontWeight.Medium, shadow = darkHalo)
            val valBoldStyle = SpanStyle(color = Color.White, fontWeight = FontWeight.Bold, shadow = darkHalo)

            val cpuText = if (hostCpuPct in 0..100) String.format(Locale.US, "%d%%", hostCpuPct) else "--%"
            val ramText = if (hostRamPct in 0..100) String.format(Locale.US, "%d%%", hostRamPct) else "--%"
            val liveMbps = String.format(Locale.US, "%.1f Mbps", hud.bitrateMbps)
            val liveDecode = String.format(Locale.US, "%.1f ms", hud.decodeMs)
            val livePing = "${hud.rttMs} ms"

            Column(
                modifier = Modifier
                    .align(Alignment.TopStart)
                    .padding(start = 12.dp, top = 30.dp, end = 12.dp)
                    .clip(RoundedCornerShape(9.dp))
                    .background(hudBg)
                    .padding(horizontal = 9.dp, vertical = 5.dp),
                verticalArrangement = Arrangement.spacedBy(1.5.dp)
            ) {
                Text(
                    text = buildAnnotatedString {
                        withStyle(SpanStyle(color = cpuColor, fontWeight = FontWeight.Bold, shadow = cpuNeon)) {
                            append("CPU: $cpuText")
                        }
                        withStyle(sepStyle) { append(" | ") }
                        withStyle(mainStyle) { append("${hud.width}×${hud.height} ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(valBoldStyle) { append("${hud.hostHz}Hz") }
                        withStyle(bracketStyle) { append("]") }
                        withStyle(sepStyle) { append(" · ") }
                        withStyle(mainStyle) { append("${hud.codecLabel} ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(valBoldStyle) { append("4:2:0") }
                        withStyle(bracketStyle) { append("]") }
                        withStyle(sepStyle) { append(" · ") }
                        withStyle(mainStyle) { append("${hud.renderFps} FPS") }
                        withStyle(sepStyle) { append(" · ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(SpanStyle(color = routeColor, fontWeight = FontWeight.Bold, shadow = routeNeon)) {
                            append(routeLabel)
                        }
                        withStyle(bracketStyle) { append("]") }
                    },
                    fontSize = 10.5.sp,
                    lineHeight = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    fontFamily = FontFamily.SansSerif
                )
                Text(
                    text = buildAnnotatedString {
                        withStyle(SpanStyle(color = ramColor, fontWeight = FontWeight.Bold, shadow = ramNeon)) {
                            append("RAM: $ramText")
                        }
                        withStyle(sepStyle) { append(" | ") }
                        withStyle(labelStyle) { append("Bitrate ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(valBoldStyle) { append(liveMbps) }
                        withStyle(bracketStyle) { append("]") }
                        withStyle(sepStyle) { append(" · ") }
                        withStyle(labelStyle) { append("Decode ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(valBoldStyle) { append(liveDecode) }
                        withStyle(bracketStyle) { append("]") }
                        withStyle(sepStyle) { append(" · ") }
                        withStyle(labelStyle) { append("Ping ") }
                        withStyle(bracketStyle) { append("[") }
                        withStyle(SpanStyle(color = pingColor, fontWeight = FontWeight.Bold, shadow = pingNeon)) {
                            append(livePing)
                        }
                        withStyle(bracketStyle) { append("]") }
                        if (hud.poorNet) {
                            withStyle(SpanStyle(color = Color(0xFFFDE047), fontWeight = FontWeight.Bold, shadow = darkHalo)) {
                                append(" · ${Strings.tr(lang, "poorNet")}")
                            }
                        }
                    },
                    fontSize = 10.5.sp,
                    lineHeight = 14.sp,
                    fontWeight = FontWeight.SemiBold,
                    fontFamily = FontFamily.SansSerif
                )
            }
        }

        // Floating Translucent Control Toolbar + Seamless Apple-Notch Collapse Chevron (^)
        if (!isConnecting && errorMessage == null) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopCenter)
                    .padding(top = 8.dp, start = 10.dp, end = 10.dp)
            ) {
                if (!toolbarExpanded) {
                    Box(
                        modifier = Modifier
                            .clip(CircleShape)
                            .background(Color(0x88101420))
                            .clickable {
                                toolbarExpanded = true
                                toolbarTick++
                            }
                            .padding(horizontal = 16.dp, vertical = 5.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Box(
                            modifier = Modifier
                                .width(28.dp)
                                .height(3.5.dp)
                                .clip(CircleShape)
                                .background(Color(0xB3FFFFFF))
                        )
                    }
                } else {
                    val glassColor = Color(0xE80F131E)
                    val rotLabel = if (rotationMode == "portrait") {
                        Strings.tr(lang, "rotPortrait")
                    } else {
                        Strings.tr(lang, "rotLandscape")
                    }
                    val rotIcon = if (rotationMode == "portrait") {
                        Icons.Rounded.StayCurrentPortrait
                    } else {
                        Icons.Rounded.StayCurrentLandscape
                    }
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Column(
                            modifier = Modifier
                                .clip(RoundedCornerShape(16.dp))
                                .background(glassColor),
                            horizontalAlignment = Alignment.CenterHorizontally
                        ) {
                            Row(
                                modifier = Modifier
                                    .horizontalScroll(rememberScrollState())
                                    .padding(horizontal = 8.dp, vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(4.dp)
                            ) {
                                PillToolButton(
                                    icon = Icons.Rounded.Keyboard,
                                    label = Strings.tr(lang, "kbBtn"),
                                    active = kbExtrasVisible,
                                    onClick = { toolbarTick++; onToggleKeyboard() }
                                )
                                PillToolButton(
                                    icon = if (isTrackpad) Icons.Rounded.Mouse else Icons.Rounded.TouchApp,
                                    label = if (isTrackpad) Strings.tr(lang, "trackpadBtn") else Strings.tr(lang, "touchBtn"),
                                    active = isTrackpad,
                                    onClick = { toolbarTick++; onToggleTrackpad() }
                                )
                                PillToolButton(
                                    icon = Icons.Rounded.SportsEsports,
                                    label = Strings.tr(lang, "gameModeBtn"),
                                    active = isGameMode,
                                    onClick = { toolbarTick++; onToggleGameMode() }
                                )
                                PillToolButton(
                                    icon = Icons.Rounded.Tune,
                                    label = Strings.tr(lang, "bitrateBtn"),
                                    active = bitratePanelOpen,
                                    onClick = {
                                        bitratePanelOpen = !bitratePanelOpen
                                        if (bitratePanelOpen) {
                                            draftBitrate = sessionBitrateMbps.coerceIn(
                                                AppRepository.MIN_BITRATE_MBPS,
                                                AppRepository.MAX_BITRATE_MBPS
                                            )
                                        }
                                        toolbarTick++
                                    }
                                )
                                PillToolButton(
                                    icon = rotIcon,
                                    label = rotLabel,
                                    active = false,
                                    onClick = { toolbarTick++; onCycleRotation() }
                                )
                                PillToolButton(
                                    icon = if (audioEnabled) Icons.AutoMirrored.Rounded.VolumeUp else Icons.AutoMirrored.Rounded.VolumeOff,
                                    label = Strings.tr(lang, "audioBtn"),
                                    active = audioEnabled,
                                    onClick = { toolbarTick++; onToggleAudio() }
                                )
                                PillToolButton(
                                    icon = Icons.Rounded.FilterCenterFocus,
                                    label = Strings.tr(lang, "gatherBtn"),
                                    active = false,
                                    onClick = { toolbarTick++; onGatherWindows() }
                                )
                                PillToolButton(
                                    icon = Icons.Rounded.Speed,
                                    label = Strings.tr(lang, "hudBtn"),
                                    active = showHud,
                                    onClick = { toolbarTick++; onToggleHud() }
                                )
                                PillToolButton(
                                    icon = Icons.Rounded.PowerSettingsNew,
                                    label = Strings.tr(lang, "exitBtn"),
                                    danger = true,
                                    onClick = onDisconnect
                                )
                            }

                            if (bitratePanelOpen) {
                                Box(
                                    modifier = Modifier
                                        .widthIn(min = 320.dp, max = 460.dp)
                                        .height(1.dp)
                                        .background(Color(0x18FFFFFF))
                                )
                                Column(
                                    modifier = Modifier
                                        .widthIn(min = 320.dp, max = 460.dp)
                                        .padding(horizontal = 12.dp, vertical = 9.dp),
                                    horizontalAlignment = Alignment.CenterHorizontally,
                                    verticalArrangement = Arrangement.spacedBy(8.dp)
                                ) {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        verticalAlignment = Alignment.CenterVertically,
                                        horizontalArrangement = Arrangement.spacedBy(8.dp)
                                    ) {
                                        Text(
                                            text = "5",
                                            color = Color(0xFF94A3B8),
                                            fontSize = 11.sp,
                                            fontFamily = FontFamily.Monospace
                                        )
                                        CompactBitrateSlider(
                                            valueMbps = draftBitrate,
                                            modifier = Modifier.weight(1f),
                                            onValueChange = { next ->
                                                draftBitrate = next
                                                toolbarTick++
                                            },
                                            onDragStateChanged = { dragging ->
                                                isDraggingSlider = dragging
                                                toolbarTick++
                                            }
                                        )
                                        Text(
                                            text = AppRepository.MAX_BITRATE_MBPS.toString(),
                                            color = Color(0xFF94A3B8),
                                            fontSize = 11.sp,
                                            fontFamily = FontFamily.Monospace
                                        )
                                        Text(
                                            text = "$draftBitrate Mbps",
                                            color = Color(0xFF34E085),
                                            fontSize = 12.sp,
                                            fontWeight = FontWeight.Bold,
                                            fontFamily = FontFamily.Monospace
                                        )
                                        Box(
                                            modifier = Modifier
                                                .clip(RoundedCornerShape(8.dp))
                                                .background(Color(0xFF10C464))
                                                .clickable {
                                                    bitratePanelOpen = false
                                                    toolbarTick++
                                                    onApplyBitrate(draftBitrate)
                                                }
                                                .padding(horizontal = 11.dp, vertical = 5.dp)
                                        ) {
                                            Text(
                                                text = Strings.tr(lang, "applyBtn"),
                                                color = Color.White,
                                                fontSize = 11.5.sp,
                                                fontWeight = FontWeight.Bold
                                            )
                                        }
                                    }
                                    Row(
                                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                                        verticalAlignment = Alignment.CenterVertically
                                    ) {
                                        for (preset in intArrayOf(10, 20, 40, 60, 80)) {
                                            val sel = draftBitrate == preset
                                            Box(
                                                modifier = Modifier
                                                    .clip(RoundedCornerShape(7.dp))
                                                    .background(if (sel) Color(0x3810C464) else Color(0x14FFFFFF))
                                                    .clickable {
                                                        draftBitrate = preset
                                                        toolbarTick++
                                                    }
                                                    .padding(horizontal = 10.dp, vertical = 4.dp)
                                            ) {
                                                Text(
                                                    text = "${preset}M",
                                                    color = if (sel) Color(0xFF34E085) else Color(0xFFCBD5E1),
                                                    fontSize = 11.sp,
                                                    fontWeight = FontWeight.Bold,
                                                    fontFamily = FontFamily.Monospace
                                                )
                                            }
                                        }
                                    }
                                }
                            }
                        }

                        // Seamless Apple-Notch bottom-center collapse chevron (^) with zero raised circle/pill
                        AppleNotchCollapseHandle(
                            fillColor = glassColor,
                            onClick = {
                                toolbarExpanded = false
                                bitratePanelOpen = false
                            }
                        )
                    }
                }
            }
        }

        // Concise bottom-center session toast pill
        AnimatedVisibility(
            visible = !toastText.isNullOrBlank() && !isConnecting && errorMessage == null,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .imePadding()
                .padding(bottom = if (kbExtrasVisible) 62.dp else 22.dp)
        ) {
            Box(
                modifier = Modifier
                    .clip(CircleShape)
                    .background(Color(0xEB0B261C))
                    .padding(horizontal = 14.dp, vertical = 6.dp)
            ) {
                Text(
                    text = toastText.orEmpty(),
                    color = Color(0xFF6EE7B7),
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold
                )
            }
        }

        // Borderless Quick Windows Modifier Keys Bar when Soft Keyboard is open
        AnimatedVisibility(
            visible = kbExtrasVisible && !isConnecting && errorMessage == null,
            enter = fadeIn(),
            exit = fadeOut(),
            modifier = Modifier
                .align(Alignment.BottomCenter)
                .imePadding()
                .padding(bottom = 12.dp)
        ) {
            Row(
                modifier = Modifier
                    .clip(RoundedCornerShape(12.dp))
                    .background(Color(0xE6111420))
                    .padding(horizontal = 8.dp, vertical = 6.dp),
                horizontalArrangement = Arrangement.spacedBy(6.dp)
            ) {
                QuickKeyChip("Esc") { onSendQuickKey(0x1B, 0) }
                QuickKeyChip("Tab") { onSendQuickKey(0x09, 0) }
                QuickKeyChip("Win") { onSendQuickKey(0x5B, 0) }
                QuickKeyChip("Ctrl+C") { onSendQuickKey(0x43, NativeCore.MODIFIER_CTRL) }
                QuickKeyChip("Ctrl+V") { onSendQuickKey(0x56, NativeCore.MODIFIER_CTRL) }
                QuickKeyChip("Alt+Tab") { onSendQuickKey(0x09, NativeCore.MODIFIER_ALT) }
                QuickKeyChip("Del") { onSendQuickKey(0x2E, 0) }
            }
        }

        // Borderless Connecting Overlay
        if (isConnecting) {
            Column(
                modifier = Modifier
                    .align(Alignment.Center)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0xE0111420))
                    .padding(horizontal = 28.dp, vertical = 22.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                CircularProgressIndicator(
                    color = Color(0xFF10C464),
                    strokeWidth = 3.dp,
                    modifier = Modifier.size(30.dp)
                )
                Text(
                    text = Strings.tr(lang, "connecting"),
                    color = Color.White,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Bold
                )
                if (stageText.isNotBlank()) {
                    Text(
                        text = stageText,
                        color = Color(0xFFA6AEC4),
                        fontSize = 12.sp,
                        fontFamily = FontFamily.Monospace
                    )
                }
            }
        }

        // Borderless Error Modal if Connect Failed or Terminated Unexpectedly
        if (errorMessage != null) {
            Column(
                modifier = Modifier
                    .align(Alignment.Center)
                    .widthIn(max = 360.dp)
                    .clip(RoundedCornerShape(16.dp))
                    .background(Color(0xEB12141E))
                    .padding(20.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
                verticalArrangement = Arrangement.spacedBy(12.dp)
            ) {
                Text(
                    text = errorMessage,
                    color = Color(0xFFFB7185),
                    fontSize = 13.5.sp,
                    fontWeight = FontWeight.SemiBold
                )
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(Color(0xFF10C464))
                        .clickable(onClick = onDisconnect)
                        .padding(horizontal = 22.dp, vertical = 9.dp)
                ) {
                    Text(
                        text = Strings.tr(lang, "exitBtn"),
                        color = Color.White,
                        fontSize = 13.sp,
                        fontWeight = FontWeight.Bold
                    )
                }
            }
        }
    }
}

@Composable
private fun AppleNotchCollapseHandle(
    fillColor: Color,
    onClick: () -> Unit
) {
    Box(
        modifier = Modifier
            .width(82.dp)
            .height(18.dp)
            .clickable(onClick = onClick),
        contentAlignment = Alignment.Center
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val w = size.width
            val h = size.height
            val r = 9.dp.toPx().coerceAtMost(h * 0.5f)
            val br = (h - r).coerceAtLeast(4.dp.toPx())
            val leftX = r
            val rightX = w - r
            val k = 0.45f

            val notchPath = Path().apply {
                moveTo(0f, 0f)
                lineTo(w, 0f)
                // Right concave shoulder fillet
                cubicTo(rightX + r * k, 0f, rightX, r * k, rightX, r)
                // Right bottom rounded corner
                cubicTo(rightX, h - br * k, rightX - br * k, h, rightX - br, h)
                lineTo(leftX + br, h)
                // Left bottom rounded corner
                cubicTo(leftX + br * k, h, leftX, h - br * k, leftX, r)
                // Left concave shoulder fillet
                cubicTo(leftX, r * k, leftX - r * k, 0f, 0f, 0f)
                close()
            }
            drawPath(path = notchPath, color = fillColor)

            // Crisp upward chevron (^) directly on seamless notch background — zero raised circle/pill
            val cx = w * 0.5f
            val cy = h * 0.48f
            val halfW = 5.5.dp.toPx()
            val halfH = 2.6.dp.toPx()
            val chevron = Path().apply {
                moveTo(cx - halfW, cy + halfH)
                lineTo(cx, cy - halfH)
                lineTo(cx + halfW, cy + halfH)
            }
            drawPath(
                path = chevron,
                color = Color(0xD9E2E8F0),
                style = Stroke(
                    width = 1.9.dp.toPx(),
                    cap = StrokeCap.Round,
                    join = StrokeJoin.Round
                )
            )
        }
    }
}

@Composable
private fun CompactBitrateSlider(
    valueMbps: Int,
    modifier: Modifier = Modifier,
    onValueChange: (Int) -> Unit,
    onDragStateChanged: (Boolean) -> Unit
) {
    val latestOnChange by rememberUpdatedState(onValueChange)
    val latestOnDrag by rememberUpdatedState(onDragStateChanged)
    var trackWidthPx by remember { mutableIntStateOf(1) }
    val density = LocalDensity.current
    val thumbSizeDp = 15.dp
    val thumbRadiusPx = with(density) { (thumbSizeDp / 2).toPx() }
    val minMbps = AppRepository.MIN_BITRATE_MBPS
    val maxMbps = AppRepository.MAX_BITRATE_MBPS
    val spanMbps = (maxMbps - minMbps).toFloat()
    val fraction = ((valueMbps.coerceIn(minMbps, maxMbps) - minMbps) / spanMbps).coerceIn(0f, 1f)

    fun xToMbps(x: Float): Int {
        val usable = (trackWidthPx - thumbRadiusPx * 2f).coerceAtLeast(1f)
        val f = ((x - thumbRadiusPx) / usable).coerceIn(0f, 1f)
        val snapped = (minMbps + ((f * spanMbps) / 5f).roundToInt() * 5).coerceIn(minMbps, maxMbps)
        return snapped
    }

    Box(
        modifier = modifier
            .height(26.dp)
            .onSizeChanged { trackWidthPx = it.width.coerceAtLeast(1) }
            .pointerInput(Unit) {
                detectTapGestures { pos ->
                    latestOnChange(xToMbps(pos.x))
                }
            }
            .pointerInput(Unit) {
                detectHorizontalDragGestures(
                    onDragStart = { pos ->
                        latestOnDrag(true)
                        latestOnChange(xToMbps(pos.x))
                    },
                    onDragEnd = { latestOnDrag(false) },
                    onDragCancel = { latestOnDrag(false) },
                    onHorizontalDrag = { change, _ ->
                        change.consume()
                        latestOnChange(xToMbps(change.position.x))
                    }
                )
            },
        contentAlignment = Alignment.CenterStart
    ) {
        // Inactive track
        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(4.dp)
                .clip(CircleShape)
                .background(Color(0x2EFFFFFF))
        )
        // Active emerald track
        Box(
            modifier = Modifier
                .fillMaxWidth(fraction)
                .height(4.dp)
                .clip(CircleShape)
                .background(Color(0xFF10C464))
        )
        // Crisp white-bordered emerald thumb
        val usable = (trackWidthPx - thumbRadiusPx * 2f).coerceAtLeast(0f)
        val thumbOffsetX = (usable * fraction).roundToInt()
        Box(
            modifier = Modifier
                .offset { IntOffset(thumbOffsetX, 0) }
                .size(thumbSizeDp)
                .clip(CircleShape)
                .background(Color(0xFFF8FAFC))
                .padding(2.5.dp)
                .clip(CircleShape)
                .background(Color(0xFF10C464))
        )
    }
}

@Composable
private fun PillToolButton(
    icon: androidx.compose.ui.graphics.vector.ImageVector,
    label: String,
    active: Boolean = false,
    danger: Boolean = false,
    onClick: () -> Unit
) {
    val bg = when {
        danger -> Color(0x38F43F5E)
        active -> Color(0x3310C464)
        else -> Color(0x14FFFFFF)
    }
    val fg = when {
        danger -> Color(0xFFFB7185)
        active -> Color(0xFF34E085)
        else -> Color(0xFFE4E6EF)
    }
    Row(
        modifier = Modifier
            .clip(CircleShape)
            .background(bg)
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(4.dp)
    ) {
        Icon(icon, contentDescription = label, tint = fg, modifier = Modifier.size(16.dp))
        Text(text = label, color = fg, fontSize = 11.5.sp, fontWeight = FontWeight.SemiBold, maxLines = 1)
    }
}

@Composable
private fun QuickKeyChip(label: String, onClick: () -> Unit) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(Color(0x1EFFFFFF))
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 6.dp)
    ) {
        Text(
            text = label,
            color = Color(0xFFF1F5F9),
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Bold,
            fontFamily = FontFamily.Monospace
        )
    }
}

/**
 * Lightweight View hosting a dedicated `BaseInputConnection(this, false)` that mirrors live
 * IME composing diffs onto the remote Host PC with zero `EditText` buffer desync.
 * Supports Samsung HoneyBoard, Gboard, SwiftKey, Vietnamese Telex/VNI, Emoji, and hardware keyboards.
 */
private class RemoteImeView(
    context: Context,
    private val inputController: InputController
) : View(context) {

    private val conn = RemoteInputConnection(this, inputController)

    init {
        isFocusable = true
        isFocusableInTouchMode = true
    }

    override fun onCheckIsTextEditor(): Boolean = true

    override fun onCreateInputConnection(outAttrs: EditorInfo): InputConnection {
        outAttrs.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE
        outAttrs.imeOptions =
            EditorInfo.IME_FLAG_NO_EXTRACT_UI or EditorInfo.IME_FLAG_NO_FULLSCREEN or EditorInfo.IME_ACTION_NONE
        val len = conn.composingLength()
        outAttrs.initialSelStart = len
        outAttrs.initialSelEnd = len
        return conn
    }

    fun resetComposing() {
        conn.resetComposing()
    }
}

private class RemoteInputConnection(
    targetView: View,
    private val inputController: InputController
) : BaseInputConnection(targetView, false) {

    private var composing: String = ""

    fun composingLength(): Int = composing.length

    fun resetComposing() {
        composing = ""
    }

    private fun toCodePoints(s: String): IntArray {
        val count = s.codePointCount(0, s.length)
        val out = IntArray(count)
        var offset = 0
        for (i in 0 until count) {
            val cp = s.codePointAt(offset)
            out[i] = cp
            offset += Character.charCount(cp)
        }
        return out
    }

    private fun dropLastCodePoints(s: String, count: Int): String {
        if (s.isEmpty() || count <= 0) return s
        val total = s.codePointCount(0, s.length)
        if (count >= total) return ""
        val endIdx = s.offsetByCodePoints(0, total - count)
        return s.substring(0, endIdx)
    }

    private fun applyDiffAndSend(newText: String, clearAfter: Boolean) {
        val oldCps = toCodePoints(composing)
        val newCps = toCodePoints(newText)
        val minLen = minOf(oldCps.size, newCps.size)
        var common = 0
        while (common < minLen && oldCps[common] == newCps[common]) {
            common++
        }
        val deleteCount = oldCps.size - common
        if (deleteCount > 0) {
            repeat(deleteCount.coerceAtMost(64)) {
                inputController.sendQuickWinKey(0x08, 0)
            }
        }
        if (common < newCps.size) {
            val sb = StringBuilder()
            for (i in common until newCps.size) {
                sb.appendCodePoint(newCps[i])
            }
            inputController.sendSmartText(sb.toString())
        }
        composing = if (clearAfter) "" else newText
    }

    override fun setComposingText(text: CharSequence?, newCursorPosition: Int): Boolean {
        applyDiffAndSend(text?.toString().orEmpty(), clearAfter = false)
        return true
    }

    override fun commitText(text: CharSequence?, newCursorPosition: Int): Boolean {
        applyDiffAndSend(text?.toString().orEmpty(), clearAfter = true)
        return true
    }

    override fun finishComposingText(): Boolean {
        // Composing text is already mirrored live on the Host PC; just clear local tracking.
        composing = ""
        return true
    }

    override fun setComposingRegion(start: Int, end: Int): Boolean = true

    override fun getTextBeforeCursor(n: Int, flags: Int): CharSequence {
        if (n <= 0 || composing.isEmpty()) return ""
        return if (composing.length <= n) composing else composing.substring(composing.length - n)
    }

    override fun getTextAfterCursor(n: Int, flags: Int): CharSequence = ""

    override fun deleteSurroundingText(beforeLength: Int, afterLength: Int): Boolean {
        if (beforeLength > 0) {
            val cpCount = if (composing.isNotEmpty()) {
                val startIdx = (composing.length - beforeLength).coerceAtLeast(0)
                val inComp = composing.codePointCount(startIdx, composing.length)
                val extra = (beforeLength - composing.length).coerceAtLeast(0)
                composing = composing.substring(0, startIdx)
                inComp + extra
            } else {
                beforeLength
            }
            repeat(cpCount.coerceAtMost(32)) {
                inputController.sendQuickWinKey(0x08, 0)
            }
        }
        if (afterLength > 0) {
            repeat(afterLength.coerceAtMost(32)) {
                inputController.sendQuickWinKey(0x2E, 0)
            }
        }
        return true
    }

    override fun deleteSurroundingTextInCodePoints(beforeLength: Int, afterLength: Int): Boolean {
        if (beforeLength > 0) {
            composing = dropLastCodePoints(composing, beforeLength)
            repeat(beforeLength.coerceAtMost(32)) {
                inputController.sendQuickWinKey(0x08, 0)
            }
        }
        if (afterLength > 0) {
            repeat(afterLength.coerceAtMost(32)) {
                inputController.sendQuickWinKey(0x2E, 0)
            }
        }
        return true
    }

    override fun sendKeyEvent(event: KeyEvent): Boolean {
        if (event.action == KeyEvent.ACTION_DOWN) {
            when (event.keyCode) {
                KeyEvent.KEYCODE_DEL -> composing = dropLastCodePoints(composing, 1)
                KeyEvent.KEYCODE_SHIFT_LEFT,
                KeyEvent.KEYCODE_SHIFT_RIGHT,
                KeyEvent.KEYCODE_CTRL_LEFT,
                KeyEvent.KEYCODE_CTRL_RIGHT,
                KeyEvent.KEYCODE_ALT_LEFT,
                KeyEvent.KEYCODE_ALT_RIGHT,
                KeyEvent.KEYCODE_META_LEFT,
                KeyEvent.KEYCODE_META_RIGHT -> {}
                else -> composing = ""
            }
        }
        inputController.onKeyEvent(event)
        return true
    }
}
