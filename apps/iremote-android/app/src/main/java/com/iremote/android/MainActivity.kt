package com.iremote.android

import android.content.Context
import android.content.Intent
import android.content.pm.ActivityInfo
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import android.view.WindowManager
import java.net.Inet4Address
import java.net.NetworkInterface
import java.util.concurrent.atomic.AtomicInteger
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.iremote.android.core.HardwareDetector
import com.iremote.android.core.NativeCore
import com.iremote.android.data.*
import com.iremote.android.stream.DisplayRefreshController
import com.iremote.android.stream.PendingConnectParams
import com.iremote.android.stream.StreamSessionController
import com.iremote.android.ui.*
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONArray
import org.json.JSONObject

class MainActivity : ComponentActivity() {
    private lateinit var repo: AppRepository
    private lateinit var refreshController: DisplayRefreshController
    private var savedPrefsState: MutableState<ClientPrefs>? = null
    private var draftPrefsState: MutableState<ClientPrefs>? = null
    private var accountState: MutableState<SavedAccount?>? = null
    private var isSettingsOpenFlag: Boolean = false
    private val isActivityResumed = mutableStateOf(false)
    private val resumeTick = mutableIntStateOf(0)

    private fun applyScreenRotation(mode: String) {
        val target = when (mode) {
            "portrait" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
            "landscape" -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
            else -> ActivityInfo.SCREEN_ORIENTATION_FULL_USER
        }
        if (requestedOrientation != target) {
            requestedOrientation = target
        }
    }

    private data class NetworkTransportContext(
        val localWifiSubnets: List<String>,
        val vpnActive: Boolean,
        val isCellular: Boolean
    )

    private fun collectNetworkTransportContext(): NetworkTransportContext {
        val wifiSubnets = LinkedHashSet<String>()
        var vpnActive = false
        var isCellular = false
        try {
            val cm = applicationContext.getSystemService(Context.CONNECTIVITY_SERVICE) as? ConnectivityManager
            if (cm != null) {
                val activeCaps = cm.activeNetwork?.let { cm.getNetworkCapabilities(it) }
                if (activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_VPN) == true) {
                    vpnActive = true
                }
                @Suppress("DEPRECATION")
                for (net in cm.allNetworks) {
                    val caps = cm.getNetworkCapabilities(net) ?: continue
                    if (caps.hasTransport(NetworkCapabilities.TRANSPORT_VPN)) {
                        vpnActive = true
                        continue
                    }
                    if (caps.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) ||
                        caps.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET)
                    ) {
                        val lp = cm.getLinkProperties(net) ?: continue
                        for (la in lp.linkAddresses) {
                            val addr = la.address
                            if (addr is Inet4Address && !addr.isLoopbackAddress && la.prefixLength in 1..32) {
                                addr.hostAddress?.takeIf { it.isNotBlank() }?.let { ip ->
                                    wifiSubnets.add("$ip/${la.prefixLength}")
                                }
                            }
                        }
                    }
                }
                val hasLocalLan = wifiSubnets.isNotEmpty() ||
                    (activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) == true) ||
                    (activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_ETHERNET) == true)
                isCellular = (activeCaps?.hasTransport(NetworkCapabilities.TRANSPORT_CELLULAR) == true) && !hasLocalLan
            }
        } catch (_: Throwable) {}
        return NetworkTransportContext(
            localWifiSubnets = wifiSubnets.toList(),
            vpnActive = vpnActive,
            isCellular = isCellular
        )
    }

    private fun collectBroadcastAddresses(): List<String> {
        val out = LinkedHashSet<String>()
        try {
            val nis = NetworkInterface.getNetworkInterfaces()
            while (nis != null && nis.hasMoreElements()) {
                val ni = nis.nextElement()
                if (!ni.isUp || ni.isLoopback) continue
                for (ia in ni.interfaceAddresses) {
                    if (ia.address is Inet4Address) {
                        ia.broadcast?.hostAddress?.takeIf { it.isNotBlank() }?.let { out.add(it) }
                    }
                }
            }
        } catch (_: Throwable) {}
        return out.toList()
    }

    private fun applyBorderlessWindowChrome() {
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
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        NativeCore.nInitAndroid(applicationContext)
        repo = AppRepository(applicationContext)
        val initialPrefs = repo.loadPrefs()
        syncServerConfigToNative(initialPrefs)
        applyScreenRotation(initialPrefs.screenRotation)
        applyBorderlessWindowChrome()
        refreshController = DisplayRefreshController(this) {}
        refreshController.applyForUi(window)
        val hwProfile = HardwareDetector.detect(applicationContext)

        setContent {
            val savedPrefsHolder = remember { mutableStateOf(initialPrefs) }
            val draftPrefsHolder = remember { mutableStateOf(initialPrefs) }
            val accountHolder = remember { mutableStateOf(repo.loadAccount()) }
            var savedPrefs by savedPrefsHolder
            var draftPrefs by draftPrefsHolder
            var account by accountHolder
            var devices by remember { mutableStateOf<List<DeviceItem>>(emptyList()) }
            var accountDeviceIds by remember { mutableStateOf<Set<String>>(emptySet()) }
            var localDirectIpMap by remember { mutableStateOf<Map<String, String>>(emptyMap()) }
            var history by remember { mutableStateOf<List<HistoryViewItem>>(emptyList()) }
            var settingsOpen by remember { mutableStateOf(false) }
            val refreshSeq = remember { AtomicInteger(0) }
            SideEffect {
                savedPrefsState = savedPrefsHolder
                draftPrefsState = draftPrefsHolder
                accountState = accountHolder
                isSettingsOpenFlag = settingsOpen
            }
            var targetId by remember { mutableStateOf("") }
            var targetPw by remember { mutableStateOf("") }
            val connectingHolder = remember { mutableStateOf(false) }
            var connecting by connectingHolder
            var refreshing by remember { mutableStateOf(false) }
            SideEffect {
                connectingState = connectingHolder
            }
            var toast by remember { mutableStateOf<Pair<String, Boolean>?>(null) }

            val activeSession by StreamSessionController.activeSession.collectAsStateWithLifecycle()
            val scope = rememberCoroutineScope()
            val isDark = savedPrefs.theme == "dark"
            val palette = if (isDark) DarkPalette else LightPalette

            // Keep system status/nav bar icon polarity synced with Light/Dark glass theme (100% borderless)
            LaunchedEffect(isDark) {
                enableEdgeToEdge(
                    statusBarStyle = if (isDark) {
                        SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                    } else {
                        SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT)
                    },
                    navigationBarStyle = if (isDark) {
                        SystemBarStyle.dark(android.graphics.Color.TRANSPARENT)
                    } else {
                        SystemBarStyle.light(android.graphics.Color.TRANSPARENT, android.graphics.Color.TRANSPARENT)
                    }
                )
                applyBorderlessWindowChrome()
            }

            // Apply ONLY persisted Settings screen rotation (unsaved Settings edits never rotate early)
            LaunchedEffect(savedPrefs.screenRotation) {
                applyScreenRotation(savedPrefs.screenRotation)
            }

            fun showToast(msg: String, isError: Boolean = false) {
                toast = msg to isError
                scope.launch {
                    delay(if (isError) 4200L else 2400L)
                    if (toast?.first == msg) toast = null
                }
            }

            suspend fun refreshHistoryNow(
                mySeq: Int,
                currentAccountIds: Set<String>,
                localIps: Map<String, String>,
                curPrefs: ClientPrefs,
                curAcc: SavedAccount?
            ) {
                val localEntries = withContext(Dispatchers.IO) {
                    repo.loadHistory().filterNot { currentAccountIds.contains(it.deviceId) }
                }
                if (mySeq != refreshSeq.get()) return
                if (localEntries.isEmpty()) {
                    history = emptyList()
                    return
                }
                val queryArr = JSONArray().apply {
                    localEntries.forEach { e ->
                        put(JSONObject().apply {
                            put("device_id", e.deviceId)
                            put("host_name", e.hostName)
                            val dip = localIps[e.deviceId] ?: e.directIp
                            if (!dip.isNullOrBlank()) {
                                put("direct_ip", dip)
                            }
                        })
                    }
                }
                val raw = withContext(Dispatchers.IO) {
                    NativeCore.nListHistoryStatus(
                        curAcc?.toTokenBundleJson().orEmpty(),
                        curPrefs.discoverLocalDevices,
                        queryArr.toString()
                    )
                }
                if (mySeq != refreshSeq.get()) return
                val statusMap = HashMap<String, Triple<String, Boolean, String>>()
                val nameUpdates = HashMap<String, String>()
                try {
                    val env = JSONObject(raw)
                    if (env.optBoolean("ok", false)) {
                        val arr = env.getJSONArray("data")
                        for (i in 0 until arr.length()) {
                            val o = arr.getJSONObject(i)
                            val id = o.getString("device_id")
                            val hn = o.optString("host_name", id)
                            val online = o.optBoolean("online", false)
                            val sk = o.optString("status_kind", "offline")
                            statusMap[id] = Triple(hn, online, sk)
                            if (hn.isNotBlank()) nameUpdates[id] = hn
                        }
                    }
                } catch (_: Throwable) {}

                if (nameUpdates.isNotEmpty()) {
                    withContext(Dispatchers.IO) { repo.updateHistoryHostNames(nameUpdates) }
                }
                if (mySeq != refreshSeq.get()) return

                history = localEntries.map { e ->
                    val st = statusMap[e.deviceId]
                    val localHit = localIps.containsKey(e.deviceId)
                    val isOnline = (st?.second == true) || localHit
                    val sk = when {
                        localHit -> "lan"
                        st != null -> st.third
                        else -> "offline"
                    }
                    HistoryViewItem(
                        deviceId = e.deviceId,
                        deviceIdFormatted = AppRepository.formatDeviceId(e.deviceId),
                        hostName = st?.first?.ifBlank { e.hostName } ?: e.hostName,
                        lastConnectedAt = e.lastConnectedAt,
                        hasSavedPassword = !e.savedPasswordEnc.isNullOrBlank(),
                        online = isOnline,
                        statusKind = sk
                    )
                }
            }

            suspend fun refreshAll(spin: Boolean) {
                val mySeq = refreshSeq.incrementAndGet()
                if (spin) refreshing = true
                try {
                    val curAcc = account
                    val curPrefs = savedPrefs

                    val (acctRaw, localRaw) = coroutineScope {
                        val acctJob = if (curPrefs.relayEnabled && curAcc != null) {
                            async(Dispatchers.IO) {
                                NativeCore.nListDevices(
                                    curAcc.toTokenBundleJson(),
                                    curPrefs.discoverLocalDevices,
                                    curPrefs.language
                                )
                            }
                        } else null

                        val localJob = if (curPrefs.discoverLocalDevices) {
                            async(Dispatchers.IO) {
                                val bcasts = collectBroadcastAddresses()
                                val peers = LinkedHashSet<String>().apply {
                                    addAll(repo.loadKnownMeshPeers())
                                    repo.loadHistory().forEach { h ->
                                        h.directIp?.takeIf { it.isNotBlank() }?.let { add(it) }
                                    }
                                }.toList()
                                val wm = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                                val lock = try {
                                    wm?.createMulticastLock("iRemote:LanDiscover")?.apply {
                                        setReferenceCounted(false)
                                        acquire()
                                    }
                                } catch (_: Throwable) {
                                    null
                                }
                                try {
                                    NativeCore.nDiscoverLocalHosts(
                                        JSONArray(bcasts).toString(),
                                        JSONArray(peers).toString()
                                    )
                                } finally {
                                    try {
                                        if (lock?.isHeld == true) lock.release()
                                    } catch (_: Throwable) {}
                                }
                            }
                        } else null

                        Pair(acctJob?.await(), localJob?.await())
                    }

                    if (mySeq != refreshSeq.get()) return

                    data class LocalHit(
                        val id: String,
                        val fmt: String,
                        val name: String,
                        val ip: String,
                        val supportsAccountAuth: Boolean
                    )
                    val localMap = LinkedHashMap<String, LocalHit>()
                    val discoveredMeshPeers = LinkedHashSet<String>()
                    if (localRaw != null) {
                        try {
                            val env = JSONObject(localRaw)
                            if (env.optBoolean("ok", false)) {
                                val arr = env.getJSONArray("data")
                                for (i in 0 until arr.length()) {
                                    val o = arr.getJSONObject(i)
                                    val id = o.optString("device_id", "")
                                    val ip = o.optString("ip", "")
                                    val via = o.optString("via", "")
                                    val meshIp = o.optString("netbird_ip", "").trim()
                                    if (meshIp.isNotEmpty()) {
                                        discoveredMeshPeers.add(meshIp)
                                    }
                                    if (via != "lan" && ip.isNotBlank()) {
                                        discoveredMeshPeers.add(ip.trim())
                                    }
                                    val peersArr = o.optJSONArray("mesh_peers")
                                    if (peersArr != null) {
                                        for (j in 0 until peersArr.length()) {
                                            val mp = peersArr.optString(j, "").trim()
                                            if (mp.isNotEmpty()) discoveredMeshPeers.add(mp)
                                        }
                                    }
                                    if (id.length == 9 && ip.isNotBlank()) {
                                        localMap[id] = LocalHit(
                                            id = id,
                                            fmt = o.optString("device_id_formatted", AppRepository.formatDeviceId(id)),
                                            name = o.optString("host_name", "iShine Host"),
                                            ip = ip,
                                            supportsAccountAuth = o.optBoolean("supports_account_auth", false)
                                        )
                                    }
                                }
                            }
                        } catch (_: Throwable) {}
                    }

                    val acctList = ArrayList<DeviceItem>()
                    val acctIdSet = HashSet<String>()
                    val cachedAccountMap = if (curAcc != null) {
                        withContext(Dispatchers.IO) { repo.loadAccountDeviceCache() }
                    } else emptyMap()
                    if (mySeq != refreshSeq.get()) return
                    acctIdSet.addAll(cachedAccountMap.keys)

                    if (acctRaw != null && curAcc != null) {
                        val env = JSONObject(acctRaw)
                        if (env.optBoolean("ok", false)) {
                            acctIdSet.clear()
                            val arr = env.getJSONArray("data")
                            val freshCache = LinkedHashMap<String, String>()
                            for (i in 0 until arr.length()) {
                                val o = arr.getJSONObject(i)
                                val id = o.getString("device_id")
                                val devName = o.getString("name")
                                val srvMeshIp = o.optString("netbird_ip", "").trim()
                                if (srvMeshIp.isNotEmpty()) {
                                    discoveredMeshPeers.add(srvMeshIp)
                                }
                                acctIdSet.add(id)
                                freshCache[id] = devName
                                val localHit = localMap[id]
                                val relayOnline = o.optBoolean("online", false)
                                val effOnline = relayOnline || localHit != null
                                // Mục 5.1: Ẩn hoàn toàn thiết bị Offline khỏi khung Thiết bị
                                if (!effOnline) continue
                                val isLocalHit = localHit != null
                                val relaySk = o.optString("status_kind", "relay")
                                val sk = if (isLocalHit) "lan" else relaySk
                                val canZeroPw = relayOnline || (localHit?.supportsAccountAuth == true)
                                acctList.add(
                                    DeviceItem(
                                        deviceId = id,
                                        deviceIdFormatted = o.optString("device_id_formatted", AppRepository.formatDeviceId(id)),
                                        name = devName,
                                        online = true,
                                        statusKind = sk,
                                        requiresPassword = !canZeroPw,
                                        directIp = localHit?.ip,
                                        isLocal = isLocalHit
                                    )
                                )
                            }
                            if (mySeq != refreshSeq.get()) return
                            withContext(Dispatchers.IO) {
                                repo.saveAccountDeviceCache(freshCache, replace = true)
                                repo.pruneAccountDevicesFromHistory(acctIdSet)
                            }
                            if (mySeq != refreshSeq.get()) return
                            accountDeviceIds = acctIdSet
                        } else {
                            val err = env.optString("error", "")
                            if (err.startsWith("UNAUTHORIZED:") || err.startsWith("TOKEN_EXPIRED:")) {
                                if (mySeq != refreshSeq.get()) return
                                withContext(Dispatchers.IO) {
                                    repo.saveAccount(null)
                                    NativeCore.nClearSessionCaches()
                                }
                                if (mySeq != refreshSeq.get()) return
                                account = null
                                accountDeviceIds = emptySet()
                                acctIdSet.clear()
                                showToast(
                                    Strings.localizeError(
                                        savedPrefs.language,
                                        err.removePrefix("UNAUTHORIZED:").removePrefix("TOKEN_EXPIRED:")
                                    ),
                                    true
                                )
                            } else {
                                accountDeviceIds = acctIdSet
                            }
                        }
                    } else if (curAcc != null) {
                        accountDeviceIds = acctIdSet
                    } else {
                        accountDeviceIds = emptySet()
                    }

                    // Khi Relay TẮT hoặc Server không phản hồi nhưng đang đăng nhập, thiết bị nội bộ cùng tài khoản (cache 7 ngày)
                    // chỉ ghép thành 0-PW khi Host thực sự đang bật xác thực tài khoản (supportsAccountAuth == true).
                    val alreadyAddedIds = acctList.mapTo(HashSet()) { it.deviceId }
                    if (curAcc != null) {
                        localMap.values
                            .filter {
                                acctIdSet.contains(it.id)
                                    && it.supportsAccountAuth
                                    && !alreadyAddedIds.contains(it.id)
                            }
                            .sortedBy { it.name }
                            .forEach { l ->
                                alreadyAddedIds.add(l.id)
                                acctList.add(
                                    DeviceItem(
                                        deviceId = l.id,
                                        deviceIdFormatted = l.fmt,
                                        name = l.name,
                                        online = true,
                                        statusKind = "lan",
                                        requiresPassword = false,
                                        directIp = l.ip,
                                        isLocal = true
                                    )
                                )
                            }
                    }

                    val localOnlyList = localMap.values
                        .filter { !alreadyAddedIds.contains(it.id) }
                        .sortedBy { it.name }
                        .map { l ->
                            DeviceItem(
                                deviceId = l.id,
                                deviceIdFormatted = l.fmt,
                                name = l.name,
                                online = true,
                                statusKind = "lan",
                                requiresPassword = true,
                                directIp = l.ip,
                                isLocal = true
                            )
                        }

                    if (discoveredMeshPeers.isNotEmpty()) {
                        withContext(Dispatchers.IO) {
                            discoveredMeshPeers.forEach { mp ->
                                try {
                                    repo.addKnownMeshPeer(mp)
                                } catch (_: Throwable) {}
                            }
                        }
                    }
                    if (mySeq != refreshSeq.get()) return
                    devices = acctList + localOnlyList
                    val nextDirectMap = localMap.mapValues { it.value.ip }
                    localDirectIpMap = nextDirectMap
                    refreshHistoryNow(mySeq, acctIdSet, nextDirectMap, curPrefs, account)
                } catch (_: Throwable) {
                } finally {
                    if (spin && mySeq == refreshSeq.get()) {
                        delay(350L)
                        refreshing = false
                    }
                }
            }

            // Initial load, resume refresh, & listen for stream termination / errors
            val rTick by resumeTick
            LaunchedEffect(rTick) {
                refreshAll(false)
            }

            LaunchedEffect(Unit) {
                StreamSessionController.streamEndedEvents.collect { reason ->
                    connecting = false
                    if (!reason.isNullOrBlank()) {
                        showToast(Strings.localizeError(savedPrefs.language, reason), true)
                    }
                    refreshAll(false)
                }
            }

            // Realtime device/history status polling every 6 seconds on Home while foregrounded (matching PC!)
            val resumed by isActivityResumed
            LaunchedEffect(
                resumed,
                account?.username,
                settingsOpen,
                savedPrefs.discoverLocalDevices,
                savedPrefs.relayEnabled
            ) {
                if (!resumed || settingsOpen) return@LaunchedEffect
                while (true) {
                    delay(6000L)
                    if ((account != null || savedPrefs.discoverLocalDevices) &&
                        !settingsOpen &&
                        StreamSessionController.activeSession.value == null
                    ) {
                        refreshAll(false)
                    }
                }
            }

            fun persistPrefs(next: ClientPrefs, silent: Boolean = false) {
                savedPrefs = next
                draftPrefs = next
                syncServerConfigToNative(next)
                repo.savePrefs(next, immediate = true)
                if (!silent) showToast(Strings.tr(next.language, "saved"))
            }

            fun launchStreamConnect(
                rawId: String,
                pw: String,
                quickConnect: Boolean,
                useSavedHistoryPw: Boolean
            ) {
                if (connecting) return
                val trimmedTarget = rawId.trim()
                val digitsOnly = trimmedTarget.filter { it.isDigit() }
                val isDirectTarget = trimmedTarget.isNotEmpty() &&
                    (trimmedTarget.contains('.') || trimmedTarget.contains(':') || trimmedTarget.any { it.isLetter() })
                val curAcc = account

                val targetValue = if (isDirectTarget) {
                    trimmedTarget
                } else {
                    if (digitsOnly.length != 9) {
                        showToast(Strings.tr(savedPrefs.language, "invalidIdErr"), true)
                        return
                    }
                    digitsOnly
                }

                val effectivePw = if (useSavedHistoryPw && !isDirectTarget) {
                    val dec = repo.decryptHistoryPassword(targetValue)
                    if (dec.isNullOrEmpty()) {
                        repo.clearHistoryPassword(targetValue)
                        targetId = AppRepository.formatDeviceId(targetValue)
                        targetPw = ""
                        scope.launch { refreshAll(false) }
                        showToast(Strings.tr(savedPrefs.language, "savedPwExpired"), true)
                        return
                    }
                    dec
                } else {
                    pw
                }

                connecting = true
                syncServerConfigToNative(savedPrefs)
                repo.savePrefs(savedPrefs)
                val isAcctDev = !isDirectTarget && (quickConnect || accountDeviceIds.contains(targetValue))
                val directHint = if (isDirectTarget) {
                    trimmedTarget
                } else {
                    localDirectIpMap[targetValue]
                        ?: repo.loadHistory().firstOrNull { it.deviceId == targetValue }?.directIp
                }
                val effQuickConnect = quickConnect && curAcc != null
                val netCtx = collectNetworkTransportContext()
                StreamSessionController.pendingConnect = PendingConnectParams(
                    accessToken = curAcc?.toTokenBundleJson().orEmpty(),
                    deviceId = targetValue,
                    sessionPassword = effectivePw,
                    sameAccountQuickConnect = effQuickConnect,
                    useSavedHistoryPassword = useSavedHistoryPw,
                    isAccountDevice = isAcctDev,
                    prefs = savedPrefs,
                    hardwareProfile = hwProfile,
                    directIpHint = directHint,
                    broadcastAddrs = collectBroadcastAddresses(),
                    accountLanSecret = if (curAcc != null) curAcc.accountLanSecret else null,
                    discoverLocalDevices = savedPrefs.discoverLocalDevices,
                    localWifiSubnets = netCtx.localWifiSubnets,
                    vpnActive = netCtx.vpnActive,
                    isCellular = netCtx.isCellular
                )

                try {
                    startActivity(
                        Intent(this@MainActivity, StreamActivity::class.java)
                            .addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
                    )
                } catch (e: Throwable) {
                    StreamSessionController.pendingConnect = null
                    connecting = false
                    showToast(Strings.localizeError(savedPrefs.language, e.message), true)
                }
            }

            BackHandler(enabled = settingsOpen) {
                savedPrefs = draftPrefs
                repo.savePrefs(draftPrefs, immediate = true)
                settingsOpen = false
            }

            val cfg = LocalConfiguration.current
            val isWide = cfg.screenWidthDp >= 640

            CompositionLocalProvider(LocalIRemotePalette provides palette) {
                GlassAppShell(isDark = isDark) {
                    Column(
                        modifier = Modifier
                            .fillMaxSize()
                            .windowInsetsPadding(WindowInsets.systemBars.union(WindowInsets.displayCutout))
                            .imePadding()
                    ) {
                        IRemoteTopBar(
                            appVersion = BuildConfig.VERSION_NAME,
                            settingsOpen = settingsOpen,
                            username = account?.username,
                            lang = savedPrefs.language,
                            isDark = isDark,
                            horizontalPadding = if (isWide) 28.dp else 16.dp,
                            onOpenSettings = {
                                draftPrefs = savedPrefs
                                settingsOpen = true
                            },
                            onCloseSettings = {
                                savedPrefs = draftPrefs
                                repo.savePrefs(draftPrefs, immediate = true)
                                settingsOpen = false
                            },
                            onToggleTheme = {
                                val nextTheme = if (isDark) "light" else "dark"
                                val nextSaved = savedPrefs.copy(theme = nextTheme)
                                savedPrefs = nextSaved
                                draftPrefs = draftPrefs.copy(theme = nextTheme)
                                repo.savePrefs(nextSaved)
                            },
                            onToggleLang = {
                                val nextLang = if (savedPrefs.language == "vi") "en" else "vi"
                                val nextSaved = savedPrefs.copy(language = nextLang)
                                savedPrefs = nextSaved
                                draftPrefs = draftPrefs.copy(language = nextLang)
                                repo.savePrefs(nextSaved)
                            },
                            onLogin = { u, p, totp ->
                                val raw = withContext(Dispatchers.IO) {
                                    NativeCore.nLogin(u, p, totp, savedPrefs.language)
                                }
                                try {
                                    val env = JSONObject(raw)
                                    if (!env.optBoolean("ok", false)) {
                                        Strings.localizeError(
                                            savedPrefs.language,
                                            env.optString("error", "Đăng nhập thất bại")
                                        )
                                    } else {
                                        val d = env.getJSONObject("data")
                                        val srvTokMap = mutableMapOf<String, String>()
                                        d.optJSONObject("server_tokens")?.let { tokObj ->
                                            val keys = tokObj.keys()
                                            while (keys.hasNext()) {
                                                val k = keys.next()
                                                val v = tokObj.optString(k, "")
                                                if (k.isNotBlank() && v.isNotBlank()) srvTokMap[k] = v
                                            }
                                        }
                                        val saved = SavedAccount(
                                            username = d.getString("username"),
                                            accessToken = d.getString("access_token"),
                                            serverTokens = srvTokMap,
                                            accountLanSecret = d.optString("account_lan_secret", "").takeIf { it.isNotBlank() }
                                        )
                                        withContext(Dispatchers.IO) { repo.saveAccount(saved) }
                                        account = saved
                                        scope.launch { refreshAll(true) }
                                        null
                                    }
                                } catch (e: Throwable) {
                                    Strings.localizeError(savedPrefs.language, e.message ?: "Lỗi đăng nhập")
                                }
                            },
                            onLogout = {
                                refreshSeq.incrementAndGet()
                                refreshing = false
                                StreamSessionController.disconnect()
                                account = null
                                devices = emptyList()
                                accountDeviceIds = emptySet()
                                scope.launch {
                                    withContext(Dispatchers.IO) {
                                        repo.saveAccount(null)
                                        NativeCore.nClearSessionCaches()
                                    }
                                    refreshAll(false)
                                }
                            }
                        )

                        Box(modifier = Modifier.weight(1f)) {
                            if (!settingsOpen) {
                                HomeScreen(
                                    prefs = savedPrefs,
                                    username = account?.username,
                                    activeSession = activeSession,
                                    devices = devices,
                                    history = history,
                                    connecting = connecting,
                                    refreshing = refreshing,
                                    targetId = targetId,
                                    targetPw = targetPw,
                                    isWideLayout = isWide,
                                    onTargetIdChange = { targetId = it },
                                    onTargetPwChange = { targetPw = it },
                                    onToggleGameMode = { next ->
                                        persistPrefs(savedPrefs.copy(gameMode = next), silent = true)
                                    },
                                    onRefresh = { scope.launch { refreshAll(true) } },
                                    onConnectManual = { id, pw ->
                                        val trimmedTarget = id.trim()
                                        if (trimmedTarget.contains(".") || trimmedTarget.contains(":")) {
                                            try {
                                                repo.addKnownMeshPeer(trimmedTarget)
                                            } catch (_: Throwable) {}
                                        }
                                        launchStreamConnect(id, pw, quickConnect = false, useSavedHistoryPw = false)
                                    },
                                    onConnectAccountDevice = { devId ->
                                        launchStreamConnect(devId, "", quickConnect = true, useSavedHistoryPw = false)
                                    },
                                    onConnectHistorySaved = { devId ->
                                        launchStreamConnect(devId, "", quickConnect = false, useSavedHistoryPw = true)
                                    },
                                    onFillHistoryId = { fmt ->
                                        targetId = fmt.filter { it.isDigit() }.take(9)
                                        targetPw = ""
                                    },
                                    onRemoveHistory = { devId ->
                                        repo.removeHistoryItem(devId)
                                        history = history.filterNot { it.deviceId == devId }
                                        val curAcc = account
                                        if (savedPrefs.relayEnabled && curAcc != null) {
                                            val tokBundle = curAcc.toTokenBundleJson()
                                            scope.launch(Dispatchers.IO) {
                                                try {
                                                    NativeCore.nDeleteHistory(tokBundle, devId)
                                                } catch (_: Throwable) {}
                                            }
                                        }
                                    },
                                    onClearHistory = {
                                        repo.clearAllHistory()
                                        history = emptyList()
                                        val curAcc = account
                                        if (savedPrefs.relayEnabled && curAcc != null) {
                                            val tokBundle = curAcc.toTokenBundleJson()
                                            scope.launch(Dispatchers.IO) {
                                                try {
                                                    NativeCore.nDeleteHistory(tokBundle, "")
                                                } catch (_: Throwable) {}
                                            }
                                        }
                                    },
                                    onReturnToStream = {
                                        startActivity(
                                            Intent(this@MainActivity, StreamActivity::class.java)
                                                .addFlags(Intent.FLAG_ACTIVITY_REORDER_TO_FRONT)
                                        )
                                    },
                                    onDisconnect = {
                                        StreamSessionController.disconnect()
                                    }
                                )
                            } else {
                                SettingsScreen(
                                    prefs = draftPrefs,
                                    isWideLayout = isWide,
                                    onUpdatePrefs = { next ->
                                        val networkOrDiscoveryChanged =
                                            next.relayEnabled != savedPrefs.relayEnabled ||
                                            next.relayServerUrl != savedPrefs.relayServerUrl ||
                                            next.relayBackupServers != savedPrefs.relayBackupServers ||
                                            next.discoverLocalDevices != savedPrefs.discoverLocalDevices
                                        draftPrefs = next
                                        savedPrefs = next
                                        syncServerConfigToNative(next)
                                        repo.savePrefs(next)
                                        if (networkOrDiscoveryChanged) {
                                            scope.launch { refreshAll(true) }
                                        }
                                    },
                                    onNotify = { msg, err -> showToast(msg, err) },
                                    onResetDefault = {
                                        persistPrefs(
                                            ClientPrefs(
                                                theme = savedPrefs.theme,
                                                language = savedPrefs.language,
                                                gameMode = savedPrefs.gameMode,
                                                relayEnabled = savedPrefs.relayEnabled,
                                                relayServerUrl = savedPrefs.relayServerUrl,
                                                relayBackupServers = savedPrefs.relayBackupServers,
                                                discoverLocalDevices = true,
                                                clipboardSync = true
                                            )
                                        )
                                        scope.launch { refreshAll(true) }
                                    },
                                    onSaveAndApply = { appliedPrefs ->
                                        persistPrefs(appliedPrefs)
                                        settingsOpen = false
                                        scope.launch { refreshAll(true) }
                                    }
                                )
                            }
                        }
                    }

                    // Toast Banner (exact bottom-right PC style)
                    AnimatedVisibility(
                        visible = toast != null,
                        enter = fadeIn(),
                        exit = fadeOut(),
                        modifier = Modifier
                            .align(Alignment.BottomEnd)
                            .windowInsetsPadding(WindowInsets.safeDrawing)
                            .padding(end = 18.dp, bottom = 16.dp)
                    ) {
                        toast?.let { (msg, err) ->
                            val shape = RoundedCornerShape(12.dp)
                            Box(
                                modifier = Modifier
                                    .shadow(
                                        elevation = 12.dp,
                                        shape = shape,
                                        ambientColor = if (isDark) Color(0x55000000) else Color(0x160F172A),
                                        spotColor = if (isDark) Color(0x66000000) else Color(0x1C0F172A)
                                    )
                                    .clip(shape)
                                    .background(palette.popoverBg)
                                    .padding(horizontal = 14.dp, vertical = 9.dp)
                            ) {
                                Text(
                                    text = msg,
                                    color = if (err) palette.rose else palette.primary,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.SemiBold
                                )
                            }
                        }
                    }
                }
            }
        }
    }

    private var connectingState: androidx.compose.runtime.MutableState<Boolean>? = null

    override fun onResume() {
        super.onResume()
        isActivityResumed.value = true
        if (StreamSessionController.pendingConnect == null) {
            connectingState?.value = false
        }
        accountState?.value = repo.loadAccount()
        val latest = repo.loadPrefs()
        syncServerConfigToNative(latest)
        savedPrefsState?.value = latest
        if (!isSettingsOpenFlag) {
            draftPrefsState?.value = latest
        }
        applyScreenRotation(latest.screenRotation)
        refreshController.applyForUi(window)
        resumeTick.intValue++
    }

    override fun onPause() {
        isActivityResumed.value = false
        super.onPause()
    }

    private fun syncServerConfigToNative(p: ClientPrefs) {
        try {
            val backupsJson = JSONArray().apply {
                p.relayBackupServers.forEach { s ->
                    val t = s.trim()
                    if (t.isNotEmpty()) put(t)
                }
            }.toString()
            NativeCore.nSetServerConfig(p.relayEnabled, p.relayServerUrl.trim(), backupsJson)
        } catch (_: Throwable) {
        }
    }
}
