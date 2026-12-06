package com.iremote.android.data

import android.content.Context
import com.iremote.android.core.SecretStore
import org.json.JSONArray
import org.json.JSONObject

data class ClientPrefs(
    val theme: String = "light",              // "light" | "dark"
    val language: String = "vi",              // "vi" | "en"
    val gameMode: Boolean = false,
    val bitrateMbps: Int = AppRepository.DEFAULT_BITRATE_MBPS, // 5..80 (mobile cap)
    val videoDecoder: String = "auto",        // "auto" | "hardware" | "software"
    val videoCodec: String = "auto",          // "auto" | "H.264" | "HEVC" | "AV1"
    val audioConfig: String = "stereo",       // "stereo" | "5.1" | "7.1"
    val enableAudio: Boolean = true,          // default ON; stream toolbar mute is session-only
    val framePacing: Boolean = false,
    val absoluteMouse: Boolean = true,
    val touchTrackpad: Boolean = true,
    val swapMouseButtons: Boolean = false,
    val reverseScroll: Boolean = false,
    val allowGamepad: Boolean = false,
    val swapFaceButtons: Boolean = false,
    val forceGamepadOne: Boolean = false,
    val gamepadMouse: Boolean = true,
    val keepAwake: Boolean = true,
    val showConnectionQuality: Boolean = false,
    val screenRotation: String = "auto",      // "auto" | "landscape" | "portrait"
    val relayEnabled: Boolean = false,
    val relayServerUrl: String = "",
    val relayBackupServers: List<String> = emptyList(),
    val discoverLocalDevices: Boolean = true,
    val clipboardSync: Boolean = true
)

data class SavedAccount(
    val username: String,
    val accessToken: String,
    val serverTokens: Map<String, String> = emptyMap(),
    val accountLanSecret: String? = null
) {
    fun toTokenBundleJson(): String {
        val obj = JSONObject()
        if (accessToken.isNotBlank()) {
            obj.put("_default", accessToken)
        }
        serverTokens.forEach { (srv, tok) ->
            if (srv.isNotBlank() && tok.isNotBlank()) {
                obj.put(srv, tok)
            }
        }
        return obj.toString()
    }
}

data class DeviceItem(
    val deviceId: String,
    val deviceIdFormatted: String,
    val name: String,
    val online: Boolean,
    val statusKind: String, // "lan" | "relay" | "offline"
    val requiresPassword: Boolean = false,
    val directIp: String? = null,
    val isLocal: Boolean = false
)

data class HistoryEntry(
    val deviceId: String,
    val hostName: String,
    val lastConnectedAt: Long,
    val savedPasswordEnc: String? = null,
    val directIp: String? = null
)

data class HistoryViewItem(
    val deviceId: String,
    val deviceIdFormatted: String,
    val hostName: String,
    val lastConnectedAt: Long,
    val hasSavedPassword: Boolean,
    val online: Boolean,
    val statusKind: String // "lan" | "relay" | "offline"
)

data class ActiveSessionInfo(
    val deviceId: String,
    val deviceIdFormatted: String,
    val hostName: String,
    val targetAddress: String,
    val isRelay: Boolean,
    val latencyMs: Long?,
    val width: Int,
    val height: Int,
    val fps: Int
)

class AppRepository(context: Context) {
    private val prefsStore = context.applicationContext.getSharedPreferences(
        "iremote_v1_state",
        Context.MODE_PRIVATE
    )

    @Synchronized
    fun loadPrefs(): ClientPrefs {
        val raw = prefsStore.getString(KEY_PREFS, null)
        if (raw == null) {
            if (prefsStore.getInt(KEY_PREFS_SCHEMA, 0) < CURRENT_PREFS_SCHEMA) {
                prefsStore.edit().putInt(KEY_PREFS_SCHEMA, CURRENT_PREFS_SCHEMA).apply()
            }
            return ClientPrefs()
        }
        return try {
            val o = JSONObject(raw)
            val needsMobileDefaultMigration = prefsStore.getInt(KEY_PREFS_SCHEMA, 0) < CURRENT_PREFS_SCHEMA
            val loaded = ClientPrefs(
                theme = o.optString("theme", "light"),
                language = o.optString("language", "vi"),
                gameMode = o.optBoolean("game_mode", false),
                bitrateMbps = o.optInt("bitrate_mbps", DEFAULT_BITRATE_MBPS).coerceIn(MIN_BITRATE_MBPS, MAX_BITRATE_MBPS),
                videoDecoder = o.optString("video_decoder", "auto"),
                videoCodec = o.optString("video_codec", "auto"),
                audioConfig = o.optString("audio_config", "stereo"),
                enableAudio = o.optBoolean("enable_audio", true),
                framePacing = o.optBoolean("frame_pacing", false),
                absoluteMouse = o.optBoolean("absolute_mouse", true),
                touchTrackpad = if (needsMobileDefaultMigration) true else o.optBoolean("touch_trackpad", true),
                swapMouseButtons = o.optBoolean("swap_mouse_buttons", false),
                reverseScroll = o.optBoolean("reverse_scroll", false),
                allowGamepad = o.optBoolean("allow_gamepad", false),
                swapFaceButtons = o.optBoolean("swap_face_buttons", false),
                forceGamepadOne = o.optBoolean("force_gamepad_one", false),
                gamepadMouse = o.optBoolean("gamepad_mouse", true),
                keepAwake = o.optBoolean("keep_awake", true),
                showConnectionQuality = o.optBoolean("show_connection_quality", false),
                screenRotation = when (o.optString("screen_rotation", "auto")) {
                    "portrait" -> "portrait"
                    "landscape" -> "landscape"
                    else -> "auto"
                },
                relayEnabled = o.optBoolean("relay_enabled", false),
                relayServerUrl = o.optString("relay_server_url", "").trim(),
                relayBackupServers = run {
                    val arr = o.optJSONArray("relay_backup_servers")
                    if (arr == null) emptyList()
                    else buildList {
                        for (i in 0 until arr.length()) {
                            val item = arr.optString(i, "").trim()
                            if (item.isNotEmpty()) add(item)
                        }
                    }
                },
                discoverLocalDevices = o.optBoolean("discover_local_devices", true),
                clipboardSync = o.optBoolean("clipboard_sync", true)
            )
            if (needsMobileDefaultMigration) {
                savePrefs(loaded)
            }
            loaded
        } catch (_: Exception) {
            ClientPrefs()
        }
    }

    @Synchronized
    fun savePrefs(p: ClientPrefs, immediate: Boolean = false) {
        val validRot = when (p.screenRotation) {
            "portrait" -> "portrait"
            "landscape" -> "landscape"
            else -> "auto"
        }
        val o = JSONObject().apply {
            put("theme", p.theme)
            put("language", p.language)
            put("game_mode", p.gameMode)
            put("bitrate_mbps", p.bitrateMbps.coerceIn(MIN_BITRATE_MBPS, MAX_BITRATE_MBPS))
            put("video_decoder", p.videoDecoder)
            put("video_codec", p.videoCodec)
            put("audio_config", p.audioConfig)
            put("enable_audio", p.enableAudio)
            put("frame_pacing", p.framePacing)
            put("absolute_mouse", p.absoluteMouse)
            put("touch_trackpad", p.touchTrackpad)
            put("swap_mouse_buttons", p.swapMouseButtons)
            put("reverse_scroll", p.reverseScroll)
            put("allow_gamepad", p.allowGamepad)
            put("swap_face_buttons", p.swapFaceButtons)
            put("force_gamepad_one", p.forceGamepadOne)
            put("gamepad_mouse", p.gamepadMouse)
            put("keep_awake", p.keepAwake)
            put("show_connection_quality", p.showConnectionQuality)
            put("screen_rotation", validRot)
            put("relay_enabled", p.relayEnabled)
            put("relay_server_url", p.relayServerUrl.trim())
            put("relay_backup_servers", JSONArray().apply {
                p.relayBackupServers.forEach { s ->
                    val t = s.trim()
                    if (t.isNotEmpty()) put(t)
                }
            })
            put("discover_local_devices", p.discoverLocalDevices)
            put("clipboard_sync", p.clipboardSync)
        }
        val editor = prefsStore.edit()
            .putString(KEY_PREFS, o.toString())
            .putInt(KEY_PREFS_SCHEMA, CURRENT_PREFS_SCHEMA)
        if (immediate) {
            editor.commit()
        } else {
            editor.apply()
        }
    }

    @Synchronized
    fun loadAccount(): SavedAccount? {
        val u = prefsStore.getString(KEY_USER, null)?.takeIf { it.isNotBlank() } ?: return null
        val encTok = prefsStore.getString(KEY_TOKEN_ENC, null) ?: return null
        val tok = SecretStore.decrypt(encTok)?.takeIf { it.isNotBlank() } ?: return null
        val map = mutableMapOf<String, String>()
        val encMapRaw = prefsStore.getString(KEY_SERVER_TOKENS_ENC, null)
        if (!encMapRaw.isNullOrBlank()) {
            SecretStore.decrypt(encMapRaw)?.let { jsonStr ->
                try {
                    val obj = JSONObject(jsonStr)
                    val keys = obj.keys()
                    while (keys.hasNext()) {
                        val k = keys.next()
                        val v = obj.optString(k, "")
                        if (k.isNotBlank() && v.isNotBlank()) map[k] = v
                    }
                } catch (_: Exception) {}
            }
        }
        val encLanSec = prefsStore.getString(KEY_LAN_SECRET_ENC, null)
        val lanSecret = if (!encLanSec.isNullOrBlank()) {
            SecretStore.decrypt(encLanSec)?.takeIf { it.isNotBlank() }
        } else null
        return SavedAccount(u, tok, map, lanSecret)
    }

    @Synchronized
    fun saveAccount(account: SavedAccount?) {
        if (account == null) {
            prefsStore.edit()
                .remove(KEY_USER)
                .remove(KEY_TOKEN_ENC)
                .remove(KEY_SERVER_TOKENS_ENC)
                .remove(KEY_LAN_SECRET_ENC)
                .remove(KEY_ACCOUNT_CACHE)
                .commit()
        } else {
            val enc = SecretStore.encrypt(account.accessToken)
            if (account.accessToken.isNotEmpty() && enc.isEmpty()) return
            val mapJson = JSONObject().apply {
                account.serverTokens.forEach { (k, v) ->
                    if (k.isNotBlank() && v.isNotBlank()) put(k, v)
                }
            }.toString()
            val encMap = SecretStore.encrypt(mapJson)
            if (mapJson.isNotEmpty() && encMap.isEmpty()) return
            val editor = prefsStore.edit()
                .putString(KEY_USER, account.username)
                .putString(KEY_TOKEN_ENC, enc)
                .putString(KEY_SERVER_TOKENS_ENC, encMap)
            val cleanSecret = account.accountLanSecret?.trim()?.takeIf { it.isNotEmpty() }
            if (cleanSecret != null) {
                val encSecret = SecretStore.encrypt(cleanSecret)
                if (encSecret.isNotEmpty()) {
                    editor.putString(KEY_LAN_SECRET_ENC, encSecret)
                } else {
                    editor.remove(KEY_LAN_SECRET_ENC)
                }
            } else {
                editor.remove(KEY_LAN_SECRET_ENC)
            }
            editor.commit()
        }
    }

    @Synchronized
    fun loadAccountDeviceCache(): Map<String, String> {
        val raw = prefsStore.getString(KEY_ACCOUNT_CACHE, null) ?: return emptyMap()
        val nowSec = System.currentTimeMillis() / 1000L
        return try {
            val arr = JSONArray(raw)
            val valid = LinkedHashMap<String, String>()
            val keepArr = JSONArray()
            var expiredAny = false
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                val id = o.optString("device_id", "").filter { it.isDigit() }
                val name = o.optString("name", "").trim()
                val seenAt = o.optLong("last_seen_at", 0L)
                // Tolerate small backward NTP clock adjustments (up to 1 day) without wiping valid cache.
                val withinTtl = if (nowSec >= seenAt) {
                    (nowSec - seenAt) <= ACCOUNT_CACHE_TTL_SECS
                } else {
                    (seenAt - nowSec) <= 86400L
                }
                if (id.length == 9 && withinTtl) {
                    valid[id] = if (name.isNotEmpty()) name else AppRepository.formatDeviceId(id)
                    keepArr.put(o)
                } else {
                    expiredAny = true
                }
            }
            if (expiredAny) {
                prefsStore.edit().putString(KEY_ACCOUNT_CACHE, keepArr.toString()).apply()
            }
            valid
        } catch (_: Exception) {
            emptyMap()
        }
    }

    @Synchronized
    fun saveAccountDeviceCache(devices: Map<String, String>, replace: Boolean = false) {
        if (devices.isEmpty() && !replace) return
        val nowSec = System.currentTimeMillis() / 1000L
        val existing = LinkedHashMap<String, JSONObject>()
        if (!replace) {
            try {
                val raw = prefsStore.getString(KEY_ACCOUNT_CACHE, null)
                if (raw != null) {
                    val arr = JSONArray(raw)
                    for (i in 0 until arr.length()) {
                        val o = arr.optJSONObject(i) ?: continue
                        val id = o.optString("device_id", "").filter { it.isDigit() }
                        val seenAt = o.optLong("last_seen_at", 0L)
                        val withinTtl = if (nowSec >= seenAt) {
                            (nowSec - seenAt) <= ACCOUNT_CACHE_TTL_SECS
                        } else {
                            (seenAt - nowSec) <= 86400L
                        }
                        if (id.length == 9 && withinTtl) {
                            existing[id] = o
                        }
                    }
                }
            } catch (_: Exception) {}
        }
        devices.forEach { (rawId, rawName) ->
            val id = rawId.filter { it.isDigit() }
            if (id.length == 9) {
                existing[id] = JSONObject().apply {
                    put("device_id", id)
                    put("name", rawName.trim().ifEmpty { AppRepository.formatDeviceId(id) })
                    put("last_seen_at", nowSec)
                }
            }
        }
        val outArr = JSONArray()
        existing.values.forEach { outArr.put(it) }
        prefsStore.edit().putString(KEY_ACCOUNT_CACHE, outArr.toString()).apply()
    }

    @Synchronized
    fun loadHistory(): List<HistoryEntry> {
        val raw = prefsStore.getString(KEY_HISTORY, null) ?: return emptyList()
        return try {
            val arr = JSONArray(raw)
            val list = ArrayList<HistoryEntry>(arr.length())
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                val id = o.optString("device_id", "").filter { it.isDigit() }
                if (id.length == 9) {
                    val enc = o.optString("saved_pw_enc", "").takeIf { it.isNotBlank() }
                    val dip = o.optString("direct_ip", "").trim().takeIf { it.isNotEmpty() }
                    list.add(
                        HistoryEntry(
                            deviceId = id,
                            hostName = o.optString("host_name", id),
                            lastConnectedAt = o.optLong("last_connected_at", 0L),
                            savedPasswordEnc = enc,
                            directIp = dip
                        )
                    )
                }
            }
            list.sortedByDescending { it.lastConnectedAt }.take(20)
        } catch (_: Exception) {
            emptyList()
        }
    }

    @Synchronized
    fun saveHistory(list: List<HistoryEntry>) {
        val arr = JSONArray()
        list.sortedByDescending { it.lastConnectedAt }.take(20).forEach { e ->
            arr.put(JSONObject().apply {
                put("device_id", e.deviceId)
                put("host_name", e.hostName)
                put("last_connected_at", e.lastConnectedAt)
                if (!e.savedPasswordEnc.isNullOrBlank()) {
                    put("saved_pw_enc", e.savedPasswordEnc)
                }
                if (!e.directIp.isNullOrBlank()) {
                    put("direct_ip", e.directIp)
                }
            })
        }
        prefsStore.edit().putString(KEY_HISTORY, arr.toString()).apply()
    }

    @Synchronized
    fun upsertExternalHistory(
        deviceId: String,
        hostName: String,
        plainFixedPassword: String?,
        directIp: String? = null
    ) {
        val clean = deviceId.filter { it.isDigit() }
        if (clean.length != 9) return
        val encPw = plainFixedPassword?.takeIf { it.isNotEmpty() }?.let { SecretStore.encrypt(it) }
        val prevEntry = loadHistory().firstOrNull { it.deviceId == clean }
        val cleanIp = directIp?.trim()?.takeIf { it.isNotEmpty() } ?: prevEntry?.directIp
        val next = loadHistory().filterNot { it.deviceId == clean }.toMutableList()
        next.add(
            0,
            HistoryEntry(
                deviceId = clean,
                hostName = hostName.ifBlank { clean },
                lastConnectedAt = System.currentTimeMillis() / 1000L,
                savedPasswordEnc = encPw,
                directIp = cleanIp
            )
        )
        saveHistory(next)
        if (!cleanIp.isNullOrBlank()) {
            addKnownMeshPeer(cleanIp)
        }
    }

    @Synchronized
    fun loadKnownMeshPeers(): List<String> {
        val raw = prefsStore.getString(KEY_KNOWN_MESH_PEERS, null) ?: return emptyList()
        return try {
            val arr = JSONArray(raw)
            buildList {
                for (i in 0 until arr.length()) {
                    val v = arr.optString(i, "").trim()
                    if (v.isNotEmpty()) add(v)
                }
            }
        } catch (_: Exception) {
            emptyList()
        }
    }

    @Synchronized
    fun addKnownMeshPeer(hostOrIp: String) {
        val t = hostOrIp.trim()
        if (t.isEmpty() || t == "127.0.0.1" || t == "::1") return
        val next = loadKnownMeshPeers().filterNot { it.equals(t, ignoreCase = true) }.toMutableList()
        next.add(0, t)
        val arr = JSONArray()
        next.take(20).forEach { arr.put(it) }
        prefsStore.edit().putString(KEY_KNOWN_MESH_PEERS, arr.toString()).apply()
    }

    @Synchronized
    fun decryptHistoryPassword(deviceId: String): String? {
        val clean = deviceId.filter { it.isDigit() }
        val entry = loadHistory().firstOrNull { it.deviceId == clean } ?: return null
        return SecretStore.decrypt(entry.savedPasswordEnc)
    }

    @Synchronized
    fun clearHistoryPassword(deviceId: String) {
        val clean = deviceId.filter { it.isDigit() }
        val next = loadHistory().map {
            if (it.deviceId == clean) it.copy(savedPasswordEnc = null) else it
        }
        saveHistory(next)
    }

    @Synchronized
    fun removeHistoryItem(deviceId: String) {
        val clean = deviceId.filter { it.isDigit() }
        saveHistory(loadHistory().filterNot { it.deviceId == clean })
    }

    @Synchronized
    fun clearAllHistory() {
        saveHistory(emptyList())
    }

    @Synchronized
    fun pruneAccountDevicesFromHistory(accountDeviceIds: Set<String>) {
        if (accountDeviceIds.isEmpty()) return
        val current = loadHistory()
        val filtered = current.filterNot { accountDeviceIds.contains(it.deviceId) }
        if (filtered.size != current.size) {
            saveHistory(filtered)
        }
    }

    @Synchronized
    fun updateHistoryHostNames(updates: Map<String, String>) {
        if (updates.isEmpty()) return
        var changed = false
        val next = loadHistory().map { e ->
            val newName = updates[e.deviceId]
            if (!newName.isNullOrBlank() && newName != e.hostName) {
                changed = true
                e.copy(hostName = newName)
            } else e
        }
        if (changed) saveHistory(next)
    }

    companion object {
        const val MIN_BITRATE_MBPS = 5
        const val MAX_BITRATE_MBPS = 80
        const val DEFAULT_BITRATE_MBPS = 20

        private const val KEY_PREFS = "prefs_json"
        private const val KEY_PREFS_SCHEMA = "prefs_schema_ver"
        private const val CURRENT_PREFS_SCHEMA = 2
        private const val KEY_USER = "acct_user"
        private const val KEY_TOKEN_ENC = "acct_tok_enc"
        private const val KEY_SERVER_TOKENS_ENC = "acct_srv_toks_enc"
        private const val KEY_LAN_SECRET_ENC = "acct_lan_sec_enc"
        private const val KEY_ACCOUNT_CACHE = "acct_devices_cache_json"
        private const val ACCOUNT_CACHE_TTL_SECS = 7L * 86400L
        private const val KEY_HISTORY = "conn_history_json"
        private const val KEY_KNOWN_MESH_PEERS = "known_mesh_peers_json"

        fun formatDeviceId(raw: String): String {
            val d = raw.filter { it.isDigit() }.take(9)
            return when {
                d.length <= 3 -> d
                d.length <= 6 -> "${d.substring(0, 3)} ${d.substring(3)}"
                else -> "${d.substring(0, 3)} ${d.substring(3, 6)} ${d.substring(6)}"
            }
        }
    }
}
