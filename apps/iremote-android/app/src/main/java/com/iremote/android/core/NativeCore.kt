package com.iremote.android.core

import java.nio.ByteBuffer

/**
 * Callback surface invoked from native Rust/C threads (`moonlight-common-c` + `mousiki` Opus).
 * Preserved via proguard-rules.pro for R8 Full Mode.
 */
interface StreamEventListener {
    fun onVideoSetup(videoFormat: Int, width: Int, height: Int, redrawRate: Int): Int
    fun onVideoFrame(buffer: ByteBuffer, length: Int, frameType: Int, ptsUs: Long, rttMs: Int): Int
    fun onVideoCleanup()
    fun onAudioInit(sampleRate: Int, channelCount: Int, samplesPerFrame: Int)
    fun onAudioPcm(pcm: ShortArray, sampleCount: Int)
    fun onAudioCleanup()
    fun onStreamEvent(kind: String, code: Int, message: String)
    fun onRumble(controllerNumber: Int, lowFreq: Int, highFreq: Int)
}

/**
 * Hardened JNI bridge bound exclusively via `JNI_OnLoad` + `RegisterNatives`
 * inside `libiremote_android.so` (zero exported `Java_*` symbols in `.dynsym`).
 */
object NativeCore {
    init {
        System.loadLibrary("iremote_android")
    }

    @JvmStatic external fun nInitAndroid(context: android.content.Context)
    @JvmStatic external fun nSetServerConfig(relayEnabled: Boolean, primaryUrl: String, backupUrlsJson: String)
    @JvmStatic external fun nClearSessionCaches()
    @JvmStatic external fun nLogin(username: String, password: String, totp: String, language: String): String
    @JvmStatic external fun nListDevices(accessToken: String, discoverLocal: Boolean, language: String): String
    @JvmStatic external fun nDiscoverLocalHosts(broadcastsJson: String, extraPeersJson: String): String
    @JvmStatic external fun nListHistoryStatus(accessToken: String, discoverLocal: Boolean, itemsJson: String): String
    @JvmStatic external fun nDeleteHistory(accessToken: String, deviceId: String): String
    @JvmStatic external fun nConnectAndStream(reqJson: String, listener: StreamEventListener): String
    @JvmStatic external fun nDisconnect()
    @JvmStatic external fun nRequestIdr()
    @JvmStatic external fun nHostFeatureFlags(): Int
    @JvmStatic external fun nGetHostMetrics(): Int
    @JvmStatic external fun nGatherWindows(): Int
    @JvmStatic external fun nUpdateSessionBitrate(bitrateMbps: Int, listener: StreamEventListener): String

    @JvmStatic external fun nSendMouseMove(dx: Short, dy: Short)
    @JvmStatic external fun nSendMousePosition(x: Short, y: Short, refW: Short, refH: Short)
    @JvmStatic external fun nSendMouseButton(action: Byte, button: Int)
    @JvmStatic external fun nSendScroll(amount: Short, horizontal: Boolean)
    @JvmStatic external fun nSendKey(keyCode: Short, keyAction: Byte, modifiers: Byte, flags: Byte)
    @JvmStatic external fun nSendUtf8Text(text: String)
    @JvmStatic external fun nSendPen(
        eventType: Int,
        toolType: Int,
        penButtons: Int,
        x: Float,
        y: Float,
        pressure: Float,
        major: Float,
        minor: Float,
        rotation: Int,
        tilt: Int
    ): Int
    @JvmStatic external fun nSendControllerArrival(
        controllerNum: Int,
        activeMask: Int,
        ctype: Int,
        supportedButtons: Int,
        capabilities: Int
    )
    @JvmStatic external fun nSendController(
        controllerNum: Int,
        activeMask: Int,
        buttonFlags: Int,
        leftTrigger: Int,
        rightTrigger: Int,
        lx: Short,
        ly: Short,
        rx: Short,
        ry: Short
    )
    @JvmStatic external fun nSendClipboardText(text: String)

    // Limelight.h constants
    const val BUTTON_ACTION_PRESS: Byte = 0x07
    const val BUTTON_ACTION_RELEASE: Byte = 0x08
    const val BUTTON_LEFT = 0x01
    const val BUTTON_MIDDLE = 0x02
    const val BUTTON_RIGHT = 0x03
    const val BUTTON_X1 = 0x04
    const val BUTTON_X2 = 0x05

    const val KEY_ACTION_DOWN: Byte = 0x03
    const val KEY_ACTION_UP: Byte = 0x04
    const val MODIFIER_SHIFT: Byte = 0x01
    const val MODIFIER_CTRL: Byte = 0x02
    const val MODIFIER_ALT: Byte = 0x04
    const val MODIFIER_META: Byte = 0x08
    const val MODIFIER_EXTENDED: Byte = 0x10

    const val LI_TOUCH_EVENT_HOVER = 0x00
    const val LI_TOUCH_EVENT_DOWN = 0x01
    const val LI_TOUCH_EVENT_UP = 0x02
    const val LI_TOUCH_EVENT_MOVE = 0x03
    const val LI_TOUCH_EVENT_CANCEL = 0x04
    const val LI_ROT_UNKNOWN = 0xFFFF

    const val LI_TOOL_TYPE_PEN = 0x01
    const val LI_TOOL_TYPE_ERASER = 0x02
    const val LI_PEN_BUTTON_PRIMARY = 0x01
    const val LI_FF_PEN_TOUCH_EVENTS = 0x01

    const val VIDEO_FORMAT_MASK_H265 = 0x00000F00
    const val VIDEO_FORMAT_MASK_AV1 = 0x0000F000
    const val VIDEO_FORMAT_MASK_10BIT = 0x0000AA00
    const val FRAME_TYPE_IDR = 0x01
    const val DR_OK = 0
    const val DR_NEED_IDR = -1
}
