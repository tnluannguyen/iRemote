package com.iremote.android.stream

import android.content.Context
import android.view.Surface
import com.iremote.android.core.DeviceHardwareProfile
import com.iremote.android.core.NativeCore
import com.iremote.android.core.StreamEventListener
import com.iremote.android.data.ActiveSessionInfo
import com.iremote.android.data.AppRepository
import com.iremote.android.data.ClientPrefs
import com.iremote.android.ui.Strings
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import org.json.JSONArray
import org.json.JSONObject
import java.nio.ByteBuffer
import java.util.concurrent.atomic.AtomicBoolean

data class PendingConnectParams(
    val accessToken: String,
    val deviceId: String,
    val sessionPassword: String,
    val sameAccountQuickConnect: Boolean,
    val useSavedHistoryPassword: Boolean,
    val isAccountDevice: Boolean,
    val prefs: ClientPrefs,
    val hardwareProfile: DeviceHardwareProfile,
    val directIpHint: String? = null,
    val broadcastAddrs: List<String> = emptyList(),
    val accountLanSecret: String? = null,
    val discoverLocalDevices: Boolean = true,
    val localWifiSubnets: List<String> = emptyList(),
    val vpnActive: Boolean = false,
    val isCellular: Boolean = false
)

object StreamSessionController {
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    private val _activeSession = MutableStateFlow<ActiveSessionInfo?>(null)
    val activeSession: StateFlow<ActiveSessionInfo?> = _activeSession

    private val _hudTelemetry = MutableStateFlow(HudTelemetry())
    val hudTelemetry: StateFlow<HudTelemetry> = _hudTelemetry

    private val _hostMetrics = MutableStateFlow(-1 to -1)
    val hostMetrics: StateFlow<Pair<Int, Int>> = _hostMetrics

    private val _stageMessage = MutableStateFlow("")
    val stageMessage: StateFlow<String> = _stageMessage

    private val _streamEndedEvents = MutableSharedFlow<String?>(extraBufferCapacity = 4)
    val streamEndedEvents = _streamEndedEvents

    @Volatile var pendingConnect: PendingConnectParams? = null
    @Volatile private var videoEngine: VideoDecoderEngine? = null
    @Volatile private var audioEngine: AudioPlayerEngine? = null
    @Volatile private var activeListener: StreamEventListener? = null
    @Volatile private var metricsJob: Job? = null
    @Volatile private var disconnectJob: Job? = null
    @Volatile private var activeLanguage: String = "vi"
    private val lifecycleMutex = Mutex()
    private val isConnecting = AtomicBoolean(false)
    private val renegotiating = AtomicBoolean(false)
    @Volatile var onRumbleCallback: ((Int, Int, Int) -> Unit)? = null
    @Volatile var onVideoSizeChanged: ((Int, Int, Int) -> Unit)? = null
    @Volatile var onRemoteClipboardText: ((String) -> Unit)? = null
    @Volatile var onHdrModeChanged: ((Boolean) -> Unit)? = null
    @Volatile private var currentSurface: Surface? = null

    @Volatile var sessionGameMode: Boolean = false
    @Volatile var sessionTrackpadMode: Boolean = false
    @Volatile var sessionShowHud: Boolean = false
    @Volatile var sessionBitrateMbps: Int = AppRepository.DEFAULT_BITRATE_MBPS
    @Volatile var sessionRotationMode: String = "landscape"

    fun attachSurface(surface: Surface?) {
        currentSurface = surface
        videoEngine?.attachSurface(surface)
        if (surface != null && _activeSession.value != null) {
            NativeCore.nRequestIdr()
        }
    }

    fun updateDisplayRefreshHz(hz: Float) {
        videoEngine?.updateDisplayRefreshHz(hz)
    }

    fun updateFramePacing(enabled: Boolean) {
        videoEngine?.setFramePacing(enabled)
    }

    fun setSessionAudioEnabled(enabled: Boolean) {
        audioEngine?.setMuted(!enabled)
    }

    fun isSessionAudioEnabled(defaultEnabled: Boolean): Boolean {
        return audioEngine?.let { !it.isMuted() } ?: defaultEnabled
    }

    fun startPendingConnection(
        context: Context,
        repo: AppRepository,
        onConnected: (ActiveSessionInfo) -> Unit,
        onError: (String, Boolean) -> Unit
    ) {
        val params = pendingConnect ?: run {
            val lang = repo.loadPrefs().language
            onError(
                if (lang == "en") "Missing connection parameters." else "Thiếu thông số kết nối.",
                false
            )
            return
        }
        if (!isConnecting.compareAndSet(false, true)) {
            onError(
                if (params.prefs.language == "en") "Connection already in progress." else "Đang kết nối, vui lòng chờ.",
                false
            )
            return
        }
        pendingConnect = null
        activeLanguage = params.prefs.language

        val isGameMode = params.prefs.gameMode
        sessionGameMode = isGameMode
        sessionTrackpadMode = params.prefs.touchTrackpad
        sessionShowHud = params.prefs.showConnectionQuality
        sessionBitrateMbps = params.prefs.bitrateMbps.coerceIn(
            AppRepository.MIN_BITRATE_MBPS,
            AppRepository.MAX_BITRATE_MBPS
        )
        sessionRotationMode = if (params.prefs.screenRotation == "portrait") "portrait" else "landscape"
        val effectiveFramePacing = if (isGameMode) false else params.prefs.framePacing
        val vEngine = VideoDecoderEngine(
            context = context.applicationContext,
            hardwareProfile = params.hardwareProfile,
            decoderPref = params.prefs.videoDecoder,
            framePacing = effectiveFramePacing,
            onTelemetry = { stats -> _hudTelemetry.value = stats },
            onDecoderFatalError = { errMsg ->
                val localized = if (params.prefs.language == "en") {
                    "Video decoder failed to initialize."
                } else {
                    "Không thể khởi tạo bộ giải mã video."
                }
                disconnect()
                _streamEndedEvents.tryEmit(Strings.localizeError(params.prefs.language, localized.ifBlank { errMsg }))
            }
        ).also { it.attachSurface(currentSurface) }

        val aEngine = AudioPlayerEngine().apply {
            setMuted(!params.prefs.enableAudio)
        }
        videoEngine = vEngine
        audioEngine = aEngine

        val listener = object : StreamEventListener {
            override fun onVideoSetup(videoFormat: Int, width: Int, height: Int, redrawRate: Int): Int {
                onVideoSizeChanged?.invoke(width, height, redrawRate)
                return vEngine.setup(videoFormat, width, height, redrawRate)
            }

            override fun onVideoFrame(
                buffer: ByteBuffer,
                length: Int,
                frameType: Int,
                ptsUs: Long,
                rttMs: Int
            ): Int {
                return vEngine.submitFrame(buffer, length, frameType, ptsUs, rttMs)
            }

            override fun onVideoCleanup() {
                vEngine.cleanup()
            }

            override fun onAudioInit(sampleRate: Int, channelCount: Int, samplesPerFrame: Int) {
                aEngine.init(sampleRate, channelCount, samplesPerFrame)
            }

            override fun onAudioPcm(pcm: ShortArray, sampleCount: Int) {
                aEngine.writePcm(pcm, sampleCount)
            }

            override fun onAudioCleanup() {
                aEngine.cleanup()
            }

            override fun onStreamEvent(kind: String, code: Int, message: String) {
                when (kind) {
                    "stage" -> _stageMessage.value = message
                    "started" -> _stageMessage.value = ""
                    "poor_net" -> vEngine.setPoorNet(true)
                    "ok_net" -> vEngine.setPoorNet(false)
                    "hdr_mode" -> onHdrModeChanged?.invoke(code != 0)
                    "stage_failed" -> {
                        _stageMessage.value = message
                    }
                    "clipboard_text" -> {
                        if (params.prefs.clipboardSync && message.isNotEmpty()) {
                            onRemoteClipboardText?.invoke(message)
                        }
                    }
                    "terminated" -> {
                        if (!renegotiating.get()) {
                            val reason = if (code == 0) {
                                null
                            } else {
                                Strings.localizeError(params.prefs.language, "Kết nối bị ngắt (mã $code)")
                            }
                            disconnect()
                            _streamEndedEvents.tryEmit(reason)
                        }
                    }
                }
            }

            override fun onRumble(controllerNumber: Int, lowFreq: Int, highFreq: Int) {
                onRumbleCallback?.invoke(controllerNumber, lowFreq, highFreq)
            }
        }

        activeListener = listener

        scope.launch {
            try {
                // Wait for any in-flight asynchronous disconnect() to finish cleaning native & MediaCodec
                // BEFORE acquiring lifecycleMutex (disconnect calls nDisconnect outside lifecycleMutex so no deadlock).
                val prevDisconnect = disconnectJob
                if (prevDisconnect != null && prevDisconnect.isActive) {
                    try { prevDisconnect.join() } catch (_: Throwable) {}
                }
                lifecycleMutex.withLock {
                    val reqJson = JSONObject().apply {
                        put("access_token", params.accessToken)
                        put("device_id", params.deviceId)
                        put("session_password", params.sessionPassword)
                        put("same_account_quick_connect", params.sameAccountQuickConnect)
                        put("data_dir", context.filesDir.absolutePath)
                        put("language", params.prefs.language)
                        put(
                            "bitrate_mbps",
                            params.prefs.bitrateMbps.coerceIn(
                                AppRepository.MIN_BITRATE_MBPS,
                                AppRepository.MAX_BITRATE_MBPS
                            )
                        )
                        put("audio_config", params.prefs.audioConfig)
                        put("video_codec", params.prefs.videoCodec)
                        put("video_decoder", params.prefs.videoDecoder)
                        put("hw_supports_hevc", params.hardwareProfile.hwSupportsHevc)
                        put("hw_supports_av1", params.hardwareProfile.hwSupportsAv1)
                        // Native JNI only enables 10-bit MAIN10 when BOTH Host VDD HDR10 and Android display HDR10
                        // are active, preserving ultra-low-latency 8-bit 4:2:0 decode for all SDR streams.
                        put("hw_supports_hevc_10bit", params.hardwareProfile.hwSupportsHevc10Bit)
                        put("hw_supports_av1_10bit", params.hardwareProfile.hwSupportsAv110Bit)
                        put("display_supports_hdr10", params.hardwareProfile.displaySupportsHdr10)
                        put("sw_supports_hevc", params.hardwareProfile.swSupportsHevc)
                        put("sw_supports_av1", params.hardwareProfile.swSupportsAv1)
                        put("client_refresh_hz", params.hardwareProfile.refreshRateHz)
                        put("enable_clipboard_sync", params.prefs.clipboardSync)
                        if (!params.directIpHint.isNullOrBlank()) {
                            put("direct_ip_hint", params.directIpHint)
                        }
                        put("broadcast_addrs", JSONArray(params.broadcastAddrs))
                        if (!params.accountLanSecret.isNullOrBlank()) {
                            put("account_lan_secret", params.accountLanSecret)
                        }
                        put("discover_local_devices", params.discoverLocalDevices)
                        put("local_wifi_subnets", JSONArray(params.localWifiSubnets))
                        put("vpn_active", params.vpnActive)
                        put("is_cellular", params.isCellular)
                    }.toString()

                    val raw = NativeCore.nConnectAndStream(reqJson, listener)
                    var nativeStarted = false
                    try {
                        val env = JSONObject(raw)
                        if (!env.optBoolean("ok", false)) {
                            val defaultErr = if (params.prefs.language == "en") {
                                "Connection failed."
                            } else {
                                "Kết nối thất bại."
                            }
                            val err = env.optString("error", defaultErr)
                            val tokenExpired = err.startsWith("TOKEN_EXPIRED:")
                            val authRejected = err.startsWith("AUTH_REJECTED:")
                            val cleanErr = Strings.localizeError(
                                params.prefs.language,
                                err.removePrefix("TOKEN_EXPIRED:").removePrefix("AUTH_REJECTED:")
                            )
                            // Only clear saved Host password when the Host password itself was rejected —
                            // NEVER wipe it when the user's own iRemoteID JWT access token expired!
                            if (tokenExpired) {
                                try {
                                    repo.saveAccount(null)
                                    NativeCore.nClearSessionCaches()
                                } catch (_: Throwable) {}
                            } else if (authRejected && params.useSavedHistoryPassword) {
                                try {
                                    repo.clearHistoryPassword(params.deviceId)
                                } catch (_: Throwable) {}
                            }
                            vEngine.cleanup()
                            aEngine.cleanup()
                            onError(cleanErr, authRejected)
                            return@withLock
                        }

                        nativeStarted = true
                        val data = env.getJSONObject("data")
                        val info = ActiveSessionInfo(
                            deviceId = data.getString("device_id"),
                            deviceIdFormatted = data.getString("device_id_formatted"),
                            hostName = data.getString("host_name"),
                            targetAddress = data.getString("target_address"),
                            isRelay = data.optBoolean("is_relay", false),
                            latencyMs = if (data.isNull("latency_ms")) null else data.optLong("latency_ms"),
                            width = data.optInt("width", 1920),
                            height = data.optInt("height", 1080),
                            fps = data.optInt("fps", 60)
                        )
                        val netbirdIp = data.optString("netbird_ip", "").trim().takeIf { it.isNotEmpty() }
                        val lanIp = data.optString("lan_ip", "").trim().takeIf { it.isNotEmpty() }

                        // Persist reachable mesh/direct IPs so 4G/5G + NetBird/Tailscale discovery always finds this Host.
                        val resolvedDirectIp = params.directIpHint?.takeIf { it.isNotBlank() }
                            ?: netbirdIp
                            ?: info.targetAddress.takeIf { it != "127.0.0.1" && it.isNotBlank() }
                            ?: lanIp
                        listOfNotNull(netbirdIp, resolvedDirectIp).forEach { peer ->
                            try {
                                repo.addKnownMeshPeer(peer)
                            } catch (_: Throwable) {}
                        }
                        // Record external host history with encrypted password (Android Keystore) for 1-tap reconnect.
                        // If Host later rotates its password, 401 AUTH_REJECTED automatically clears the saved password.
                        if (!params.isAccountDevice) {
                            try {
                                repo.upsertExternalHistory(
                                    deviceId = info.deviceId,
                                    hostName = info.hostName,
                                    plainFixedPassword = params.sessionPassword.takeIf { it.isNotEmpty() },
                                    directIp = resolvedDirectIp
                                )
                            } catch (_: Throwable) {}
                        }

                        _activeSession.value = info
                        _hostMetrics.value = -1 to -1
                        _hudTelemetry.value = HudTelemetry(
                            width = info.width,
                            height = info.height,
                            hostHz = info.fps
                        )
                        startHostMetricsPoller()
                        onConnected(info)
                    } catch (e: Throwable) {
                        if (nativeStarted) {
                            try { NativeCore.nDisconnect() } catch (_: Throwable) {}
                        }
                        vEngine.cleanup()
                        aEngine.cleanup()
                        val fallbackErr = if (params.prefs.language == "en") {
                            "Session processing error."
                        } else {
                            "Lỗi xử lý phiên kết nối."
                        }
                        onError(
                            Strings.localizeError(params.prefs.language, e.message ?: fallbackErr),
                            false
                        )
                    }
                }
            } finally {
                isConnecting.set(false)
            }
        }
    }

    private fun startHostMetricsPoller() {
        metricsJob?.cancel()
        metricsJob = scope.launch {
            delay(600L)
            while (isActive && _activeSession.value != null) {
                val packed = try {
                    NativeCore.nGetHostMetrics()
                } catch (_: Throwable) {
                    -1
                }
                if (packed >= 0) {
                    val cpu = (packed ushr 8) and 0xFF
                    val ram = packed and 0xFF
                    _hostMetrics.value = cpu to ram
                }
                delay(1000L)
            }
        }
    }

    fun gatherHostWindows(onDone: (Int) -> Unit) {
        scope.launch {
            val moved = try {
                NativeCore.nGatherWindows()
            } catch (_: Throwable) {
                -1
            }
            onDone(moved)
        }
    }

    fun applySessionBitrate(bitrateMbps: Int, onDone: (Boolean, String?) -> Unit) {
        val listener = activeListener ?: run {
            onDone(false, null)
            return
        }
        if (!renegotiating.compareAndSet(false, true)) {
            onDone(false, null)
            return
        }
        val clamped = bitrateMbps.coerceIn(
            AppRepository.MIN_BITRATE_MBPS,
            AppRepository.MAX_BITRATE_MBPS
        )
        scope.launch {
            var ok = false
            var errMsg: String? = null
            try {
                val raw = NativeCore.nUpdateSessionBitrate(clamped, listener)
                val env = JSONObject(raw)
                ok = env.optBoolean("ok", false)
                if (!ok) {
                    val defaultErr = if (activeLanguage == "en") {
                        "Failed to update bitrate."
                    } else {
                        "Cập nhật Bitrate thất bại."
                    }
                    errMsg = Strings.localizeError(activeLanguage, env.optString("error", defaultErr))
                }
            } catch (e: Throwable) {
                errMsg = Strings.localizeError(activeLanguage, e.message)
            } finally {
                renegotiating.set(false)
            }
            onDone(ok, errMsg)
        }
    }

    fun disconnect() {
        pendingConnect = null
        metricsJob?.cancel()
        metricsJob = null
        activeListener = null
        renegotiating.set(false)
        _activeSession.value = null
        _hostMetrics.value = -1 to -1
        _stageMessage.value = ""
        sessionGameMode = false
        sessionTrackpadMode = false
        sessionShowHud = false
        sessionBitrateMbps = AppRepository.DEFAULT_BITRATE_MBPS
        sessionRotationMode = "landscape"
        val v = videoEngine
        val a = audioEngine
        videoEngine = null
        audioEngine = null
        disconnectJob = scope.launch {
            // Interrupt any in-flight nConnectAndStream immediately, then serialize final cleanup under lifecycleMutex.
            try { NativeCore.nDisconnect() } catch (_: Throwable) {}
            lifecycleMutex.withLock {
                v?.cleanup()
                a?.cleanup()
            }
        }
    }
}
