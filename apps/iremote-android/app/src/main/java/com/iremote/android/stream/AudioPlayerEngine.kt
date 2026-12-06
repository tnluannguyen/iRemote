package com.iremote.android.stream

import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioTrack

/**
 * Low-latency Android AudioTrack engine fed by pure-Rust `mousiki` Opus Multistream PCM frames.
 * Supports Stereo, 5.1 Surround, and 7.1 Surround cleanly from Android 8.0 (API 26) to Android 16+.
 */
class AudioPlayerEngine {
    private val lock = Any()
    private var track: AudioTrack? = null
    private var inChannels: Int = 2
    private var outChannels: Int = 2
    private var downmixBuf: ShortArray = ShortArray(0)
    @Volatile private var muted: Boolean = false

    fun isMuted(): Boolean = muted

    fun setMuted(mute: Boolean) {
        muted = mute
        synchronized(lock) {
            val t = track ?: return
            try {
                t.setVolume(if (mute) 0f else 1f)
                if (mute) {
                    t.pause()
                    t.flush()
                    t.play()
                }
            } catch (_: Throwable) {}
        }
    }

    fun init(sampleRate: Int, channelCount: Int, samplesPerFrame: Int) {
        synchronized(lock) {
            cleanupLocked()

            val safeCh = channelCount.coerceAtLeast(1)
            inChannels = safeCh

            val channelMask = when (safeCh) {
                1 -> AudioFormat.CHANNEL_OUT_MONO
                6 -> AudioFormat.CHANNEL_OUT_5POINT1
                8 -> AudioFormat.CHANNEL_OUT_7POINT1_SURROUND
                else -> AudioFormat.CHANNEL_OUT_STEREO
            }
            val requestedOutCh = when (safeCh) {
                1, 6, 8 -> safeCh
                else -> 2
            }

            val minBuf = AudioTrack.getMinBufferSize(
                sampleRate,
                channelMask,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(samplesPerFrame * requestedOutCh * 2 * 4)

            // Keep buffer tight (2x 5ms frame or hardware FastTrack minimum) for minimum Qualcomm ADSP latency
            val frameBytes = samplesPerFrame * requestedOutCh * 2
            val bufBytes = maxOf(minBuf, frameBytes * 2)

            val attrs = AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_GAME)
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
                .build()

            val fmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(channelMask)
                .build()

            val built = try {
                val t = AudioTrack.Builder()
                    .setAudioAttributes(attrs)
                    .setAudioFormat(fmt)
                    .setBufferSizeInBytes(bufBytes)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                    .build()
                outChannels = requestedOutCh
                t
            } catch (_: Throwable) {
                // Safe fallback if surround channel mask is not supported by speaker HAL -> Stereo downmix
                val stereoFmt = AudioFormat.Builder()
                    .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                    .setSampleRate(sampleRate)
                    .setChannelMask(AudioFormat.CHANNEL_OUT_STEREO)
                    .build()
                val stereoFrameBytes = samplesPerFrame * 2 * 2
                val stereoMin = AudioTrack.getMinBufferSize(
                    sampleRate,
                    AudioFormat.CHANNEL_OUT_STEREO,
                    AudioFormat.ENCODING_PCM_16BIT
                ).coerceAtLeast(stereoFrameBytes * 4)
                val stereoBuf = maxOf(stereoMin, stereoFrameBytes * 2)
                outChannels = 2
                AudioTrack.Builder()
                    .setAudioAttributes(attrs)
                    .setAudioFormat(stereoFmt)
                    .setBufferSizeInBytes(stereoBuf)
                    .setTransferMode(AudioTrack.MODE_STREAM)
                    .setPerformanceMode(AudioTrack.PERFORMANCE_MODE_LOW_LATENCY)
                    .build()
            }

            built.setVolume(if (muted) 0f else 1f)
            built.play()
            track = built
        }
    }

    fun writePcm(pcm: ShortArray, sampleCount: Int) {
        if (sampleCount <= 0 || muted) return
        synchronized(lock) {
            val t = track ?: return
            try {
                if (outChannels == 2 && inChannels >= 6) {
                    // ITU-R BS.775 downmix 5.1 (FL,FR,FC,LFE,RL,RR) / 7.1 (+SL,SR) -> Stereo
                    val frames = sampleCount / inChannels
                    val outSamples = frames * 2
                    if (outSamples <= 0) return
                    if (downmixBuf.size < outSamples) {
                        downmixBuf = ShortArray(outSamples)
                    }
                    val buf = downmixBuf
                    val hasSide = inChannels >= 8
                    for (f in 0 until frames) {
                        val base = f * inChannels
                        val fl = pcm[base].toFloat()
                        val fr = pcm[base + 1].toFloat()
                        val fc = pcm[base + 2].toFloat()
                        val rl = pcm[base + 4].toFloat()
                        val rr = pcm[base + 5].toFloat()
                        var l = fl + 0.707f * fc + 0.707f * rl
                        var r = fr + 0.707f * fc + 0.707f * rr
                        if (hasSide) {
                            l += 0.5f * pcm[base + 6].toFloat()
                            r += 0.5f * pcm[base + 7].toFloat()
                        }
                        buf[f * 2] = (l * 0.7f).toInt().coerceIn(-32768, 32767).toShort()
                        buf[f * 2 + 1] = (r * 0.7f).toInt().coerceIn(-32768, 32767).toShort()
                    }
                    t.write(buf, 0, outSamples, AudioTrack.WRITE_NON_BLOCKING)
                } else if (outChannels == 2 && inChannels == 1) {
                    // Upmix Mono -> Stereo when HAL falls back to stereo AudioTrack
                    val outSamples = sampleCount * 2
                    if (downmixBuf.size < outSamples) {
                        downmixBuf = ShortArray(outSamples)
                    }
                    val buf = downmixBuf
                    for (f in 0 until sampleCount) {
                        val s = pcm[f]
                        buf[f * 2] = s
                        buf[f * 2 + 1] = s
                    }
                    t.write(buf, 0, outSamples, AudioTrack.WRITE_NON_BLOCKING)
                } else {
                    t.write(pcm, 0, sampleCount, AudioTrack.WRITE_NON_BLOCKING)
                }
            } catch (_: Throwable) {}
        }
    }

    fun cleanup() {
        synchronized(lock) {
            cleanupLocked()
        }
    }

    private fun cleanupLocked() {
        val t = track ?: return
        track = null
        try { t.pause() } catch (_: Throwable) {}
        try { t.flush() } catch (_: Throwable) {}
        try { t.release() } catch (_: Throwable) {}
    }
}
