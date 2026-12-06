import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronDown, CloseIcon, KeyIcon, RefreshIcon } from "./components/Icons";
import { RelaySection } from "./components/RelaySection";
import { ToggleSwitch, TopBar } from "./components/TopBar";
import { localizeError, tr } from "./i18n";
import {
  ClientAppPrefs,
  ClientBootstrap,
  ClientDeviceView,
  ClientHistoryItemView,
  ClientSessionInfo,
  MoonlightClientPrefs,
  SessionsSnapshot,
  TransferProgressEvent,
} from "./types";

const DEFAULT_MOONLIGHT: MoonlightClientPrefs = {
  display_mode: "windowed",
  bitrate_mbps: 20,
  video_decoder: "auto",
  video_gpu: "",
  video_codec: "auto",
  audio_config: "stereo",
  enable_audio: true,
  vsync: true,
  absolute_mouse: true,
  capture_sys_keys: "fullscreen",
  touch_trackpad: false,
  swap_mouse_buttons: false,
  reverse_scroll: false,
  allow_gamepad: false,
  swap_face_buttons: false,
  force_gamepad_one: false,
  gamepad_mouse: true,
  background_gamepad: false,
  show_connection_quality: false,
  show_config_warnings: false,
  keep_awake: true,
  clipboard_sync: true,
};

const BITRATE_STOPS = [5, 20, 60, 100, 150] as const;

function mbpsToSliderPos(mbps: number): number {
  const clamped = Math.max(5, Math.min(150, mbps));
  const segCount = BITRATE_STOPS.length - 1;
  for (let i = 0; i < segCount; i++) {
    const lo = BITRATE_STOPS[i];
    const hi = BITRATE_STOPS[i + 1];
    if (clamped <= hi) {
      const frac = (clamped - lo) / (hi - lo);
      return ((i + frac) / segCount) * 100;
    }
  }
  return 100;
}

function sliderPosToMbps(pos: number): number {
  const clamped = Math.max(0, Math.min(100, pos));
  const segCount = BITRATE_STOPS.length - 1;
  const scaled = (clamped / 100) * segCount;
  const idx = Math.min(segCount - 1, Math.floor(scaled));
  const frac = scaled - idx;
  const lo = BITRATE_STOPS[idx];
  const hi = BITRATE_STOPS[idx + 1];
  return Math.round(lo + frac * (hi - lo));
}

function formatGroupedId(raw: string): string {
  const digits = raw.replace(/\D/g, "").slice(0, 9);
  if (digits.length <= 3) return digits;
  if (digits.length <= 6) return `${digits.slice(0, 3)} ${digits.slice(3)}`;
  return `${digits.slice(0, 3)} ${digits.slice(3, 6)} ${digits.slice(6)}`;
}

function formatIdOrHostInput(raw: string): string {
  if (raw.includes(".") || raw.includes(":") || /[a-zA-Z]/.test(raw)) {
    return raw.trim();
  }
  return formatGroupedId(raw);
}

interface DraftTab {
  id: string;
  targetId: string;
  targetPw: string;
  connecting: boolean;
}

interface StreamStageState {
  pct: number;
  stage: string;
  ready: boolean;
}

interface StreamStagePayload {
  tab_id: string;
  pct: number;
  stage: string;
  ready: boolean;
}

function stageKeyToI18n(stage: string): string {
  switch (stage) {
    case "auth":
      return "stageAuth";
    case "pairing":
      return "stagePairing";
    case "launching":
      return "stageLaunching";
    case "connecting":
      return "stageConnecting";
    case "rtsp":
      return "stageRtsp";
    case "control":
      return "stageControl";
    case "video":
      return "stageVideo";
    case "input":
      return "stageInput";
    case "waiting_frame":
      return "stageWaitingFrame";
    default:
      return "stageInit";
  }
}

export function ClientApp() {
  const [boot, setBoot] = useState<ClientBootstrap | null>(null);
  const [prefs, setPrefs] = useState<ClientAppPrefs>({
    theme: "light",
    language: "vi",
    game_mode: false,
    moonlight: DEFAULT_MOONLIGHT,
    relay_enabled: false,
    relay_server_url: "",
    relay_backup_servers: [],
    discover_local_devices: true,
  });
  const [username, setUsername] = useState<string | null>(null);
  const [sessions, setSessions] = useState<ClientSessionInfo[]>([]);
  const [activeTabId, setActiveTabId] = useState<string | null>(null);
  const [draftTabs, setDraftTabs] = useState<DraftTab[]>([]);
  const [activeDraftId, setActiveDraftId] = useState<string | null>(null);
  const [isFullscreen, setIsFullscreen] = useState(false);
  const [devices, setDevices] = useState<ClientDeviceView[]>([]);
  const [history, setHistory] = useState<ClientHistoryItemView[]>([]);
  const [transfer, setTransfer] = useState<TransferProgressEvent | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);

  // Fallback Home form state when 0 draft tabs exist (initial landing page)
  const [homeTargetId, setHomeTargetId] = useState("");
  const [homeTargetPw, setHomeTargetPw] = useState("");
  const [homeConnecting, setHomeConnecting] = useState(false);
  const [closingTabs, setClosingTabs] = useState<Record<string, boolean>>({});
  const [streamStages, setStreamStages] = useState<Record<string, StreamStageState>>({});
  const [sessionBusy, setSessionBusy] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [toast, setToast] = useState<{ msg: string; err: boolean } | null>(null);
  const pwInputRef = useRef<HTMLInputElement | null>(null);
  const viewportHostRef = useRef<HTMLDivElement | null>(null);
  const transferTimerRef = useRef<number | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const draftSeqRef = useRef(0);
  const refreshSeqRef = useRef(0);
  const savedPrefsRef = useRef<ClientAppPrefs>(prefs);
  const latestPrefsRef = useRef<ClientAppPrefs>(prefs);
  const settingsSaveTimerRef = useRef<number | null>(null);
  const saveInFlightRef = useRef(false);
  const pendingSaveRef = useRef<{ prefs: ClientAppPrefs; showToast: boolean } | null>(null);
  const saveWaitersRef = useRef<Array<() => void>>([]);
  const homeConnectTabIdRef = useRef<string | null>(null);
  const homePendingConnectRef = useRef(false);
  const activeDraft = activeDraftId
    ? (draftTabs.find((d) => d.id === activeDraftId) ?? null)
    : null;
  const targetId = activeDraft ? activeDraft.targetId : homeTargetId;
  const targetPw = activeDraft ? activeDraft.targetPw : homeTargetPw;
  const connecting = activeDraft ? activeDraft.connecting : homeConnecting;

  const setTargetId = useCallback(
    (val: string) => {
      if (activeDraftId) {
        setDraftTabs((prev) =>
          prev.map((d) => (d.id === activeDraftId ? { ...d, targetId: val } : d)),
        );
      } else {
        setHomeTargetId(val);
      }
    },
    [activeDraftId],
  );

  const setTargetPw = useCallback(
    (val: string) => {
      if (activeDraftId) {
        setDraftTabs((prev) =>
          prev.map((d) => (d.id === activeDraftId ? { ...d, targetPw: val } : d)),
        );
      } else {
        setHomeTargetPw(val);
      }
    },
    [activeDraftId],
  );

  const setDraftConnecting = useCallback((draftId: string | null, busy: boolean) => {
    if (draftId) {
      setDraftTabs((prev) =>
        prev.map((d) => (d.id === draftId ? { ...d, connecting: busy } : d)),
      );
    } else {
      setHomeConnecting(busy);
    }
  }, []);

  const clearTransferBanner = useCallback(() => {
    if (transferTimerRef.current !== null) {
      window.clearTimeout(transferTimerRef.current);
      transferTimerRef.current = null;
    }
    setTransfer(null);
  }, []);

  const showToast = useCallback((msg: string, err = false) => {
    setToast({ msg, err });
    if (toastTimerRef.current !== null) {
      window.clearTimeout(toastTimerRef.current);
    }
    toastTimerRef.current = window.setTimeout(
      () => {
        toastTimerRef.current = null;
        setToast((prev) => (prev?.msg === msg ? null : prev));
      },
      err ? 8000 : 2600,
    );
  }, []);

  const refreshHistory = useCallback(async () => {
    const reqSeq = refreshSeqRef.current;
    try {
      const list = await invoke<ClientHistoryItemView[]>("list_history_devices");
      if (refreshSeqRef.current === reqSeq) {
        setHistory(list);
      }
    } catch {
      // keep existing state on transient poll error
    }
  }, []);

  const refreshDevices = useCallback(async (spin = false) => {
    const reqSeq = ++refreshSeqRef.current;
    if (spin) setRefreshing(true);
    try {
      // Query account + local devices BEFORE history so backend account_device_ids & local_host_cache are up-to-date.
      let devList: ClientDeviceView[] | null = null;
      try {
        devList = await invoke<ClientDeviceView[]>("list_devices", { force: spin });
      } catch (e) {
        if (spin && refreshSeqRef.current === reqSeq) {
          showToast(localizeError(latestPrefsRef.current.language, e), true);
        }
      }
      if (refreshSeqRef.current !== reqSeq) return;
      if (devList) setDevices(devList);

      const histList = await invoke<ClientHistoryItemView[]>("list_history_devices").catch(
        () => null,
      );
      if (refreshSeqRef.current !== reqSeq) return;
      if (histList) setHistory(histList);
    } finally {
      if (spin) window.setTimeout(() => setRefreshing(false), 450);
    }
  }, [showToast]);

  useEffect(() => {
    void (async () => {
      try {
        const b = await invoke<ClientBootstrap>("get_bootstrap");
        setBoot(b);
        savedPrefsRef.current = b.prefs;
        latestPrefsRef.current = b.prefs;
        setPrefs(b.prefs);
        setUsername(b.username);
        const initialSessions = b.sessions ?? (b.session ? [b.session] : []);
        setSessions(initialSessions);
        if (initialSessions.length > 0) {
          setStreamStages((prev) => {
            const next = { ...prev };
            for (const s of initialSessions) {
              if (!next[s.tab_id]) {
                next[s.tab_id] = { pct: 100, stage: "ready", ready: true };
              }
            }
            return next;
          });
        }
        setActiveTabId(b.active_tab_id ?? null);
        setIsFullscreen(Boolean(b.is_fullscreen));
        await refreshDevices(false);
      } catch (e) {
        showToast(localizeError(latestPrefsRef.current.language, e), true);
      }
    })();

    const unlistenPrefs = listen<ClientAppPrefs>("prefs-updated", (e) => {
      savedPrefsRef.current = e.payload;
      // Never overwrite optimistic local edits while a save or slider debounce is still pending/in-flight.
      if (
        settingsSaveTimerRef.current === null &&
        !saveInFlightRef.current &&
        pendingSaveRef.current === null
      ) {
        latestPrefsRef.current = e.payload;
        setPrefs(e.payload);
      }
    });
    const onBeforeUnload = () => {
      if (settingsSaveTimerRef.current !== null) {
        window.clearTimeout(settingsSaveTimerRef.current);
        settingsSaveTimerRef.current = null;
        void invoke("save_client_prefs", { prefs: latestPrefsRef.current }).catch(() => {});
      }
    };
    window.addEventListener("beforeunload", onBeforeUnload);
    const unlistenSessions = listen<SessionsSnapshot>("sessions-updated", (e) => {
      const nextList = e.payload.sessions ?? [];
      setSessions(nextList);
      setActiveTabId(e.payload.active_tab_id ?? null);
      setIsFullscreen(Boolean(e.payload.is_fullscreen));
      setStreamStages((prev) => {
        const alive = new Set(nextList.map((s) => s.tab_id));
        let changed = false;
        const next: Record<string, StreamStageState> = {};
        for (const [k, v] of Object.entries(prev)) {
          if (alive.has(k)) {
            next[k] = v;
          } else {
            changed = true;
          }
        }
        return changed ? next : prev;
      });
      if (nextList.length === 0) {
        clearTransferBanner();
      }
    });
    const unlistenStreamStage = listen<StreamStagePayload>("stream-stage", (e) => {
      const { tab_id, pct, stage, ready } = e.payload;
      if (
        ready &&
        (homeConnectTabIdRef.current === tab_id ||
          (homePendingConnectRef.current && homeConnectTabIdRef.current === null))
      ) {
        homeConnectTabIdRef.current = null;
        homePendingConnectRef.current = false;
        setHomeTargetId("");
        setHomeTargetPw("");
      }
      setStreamStages((prev) => {
        const cur = prev[tab_id];
        if (cur?.ready) return prev;
        const nextPct = ready ? 100 : Math.max(cur?.pct ?? 0, pct);
        return {
          ...prev,
          [tab_id]: { pct: nextPct, stage, ready },
        };
      });
    });
    const unlistenAuthExpired = listen("auth-expired", () => {
      refreshSeqRef.current += 1;
      setUsername(null);
      clearTransferBanner();
      showToast(tr(latestPrefsRef.current.language, "errSessionExpired"), true);
      void refreshDevices(false);
    });
    const unlistenStreamErr = listen<string>("stream-error", (e) => {
      showToast(localizeError(latestPrefsRef.current.language, e.payload), true);
    });
    const unlistenHistory = listen("history-updated", () => {
      void refreshHistory();
    });
    const unlistenTransfer = listen<TransferProgressEvent>("file-transfer-progress", (e) => {
      setTransfer(e.payload);
      if (transferTimerRef.current !== null) {
        window.clearTimeout(transferTimerRef.current);
        transferTimerRef.current = null;
      }
      if (e.payload.done) {
        transferTimerRef.current = window.setTimeout(() => {
          setTransfer(null);
        }, e.payload.error ? 5000 : 3500);
      }
    });

    return () => {
      void unlistenPrefs.then((f) => f());
      void unlistenSessions.then((f) => f());
      void unlistenStreamStage.then((f) => f());
      void unlistenAuthExpired.then((f) => f());
      void unlistenStreamErr.then((f) => f());
      void unlistenHistory.then((f) => f());
      void unlistenTransfer.then((f) => f());
      if (transferTimerRef.current !== null) {
        window.clearTimeout(transferTimerRef.current);
      }
      window.removeEventListener("beforeunload", onBeforeUnload);
      if (settingsSaveTimerRef.current !== null) {
        window.clearTimeout(settingsSaveTimerRef.current);
      }
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, [clearTransferBanner, refreshDevices, refreshHistory, showToast]);

  // Realtime device status polling every 6 seconds while on Home (for Account and/or Local discovery).
  const discoverLocalOn = prefs.discover_local_devices !== false;
  useEffect(() => {
    if ((!username && !discoverLocalOn) || settingsOpen || activeTabId !== null) return;
    const id = window.setInterval(() => {
      void refreshDevices(false);
    }, 6000);
    return () => window.clearInterval(id);
  }, [username, discoverLocalOn, settingsOpen, activeTabId, refreshDevices]);

  async function drainPrefsSaveQueue(): Promise<void> {
    if (saveInFlightRef.current) {
      return new Promise<void>((resolve) => {
        saveWaitersRef.current.push(resolve);
      });
    }
    saveInFlightRef.current = true;
    try {
      while (pendingSaveRef.current !== null) {
        const job = pendingSaveRef.current;
        pendingSaveRef.current = null;
        const prevSaved = savedPrefsRef.current;
        try {
          await invoke("save_client_prefs", { prefs: job.prefs });
          savedPrefsRef.current = job.prefs;
          if (job.showToast && pendingSaveRef.current === null) {
            showToast(tr(job.prefs.language, "saved"));
          }
        } catch (e) {
          if (pendingSaveRef.current === null) {
            latestPrefsRef.current = prevSaved;
            setPrefs(prevSaved);
          }
          showToast(localizeError(latestPrefsRef.current.language, e), true);
        }
      }
    } finally {
      saveInFlightRef.current = false;
      const waiters = saveWaitersRef.current.splice(0, saveWaitersRef.current.length);
      for (const w of waiters) w();
    }
  }

  async function persistPrefs(next: ClientAppPrefs, silent = false) {
    if (settingsSaveTimerRef.current !== null) {
      window.clearTimeout(settingsSaveTimerRef.current);
      settingsSaveTimerRef.current = null;
    }
    latestPrefsRef.current = next;
    setPrefs(next);
    const prevQueued = pendingSaveRef.current;
    pendingSaveRef.current = {
      prefs: next,
      showToast: (prevQueued?.showToast ?? false) || !silent,
    };
    await drainPrefsSaveQueue();
  }

  async function patchQuickPref(patch: Partial<Pick<ClientAppPrefs, "theme" | "language">>) {
    const prev = latestPrefsRef.current;
    const next: ClientAppPrefs = { ...prev, ...patch };
    await persistPrefs(next, true);
  }

  async function flushPendingSettingsSave(showSavedToast = false) {
    const hadTimer = settingsSaveTimerRef.current !== null;
    if (hadTimer) {
      window.clearTimeout(settingsSaveTimerRef.current!);
      settingsSaveTimerRef.current = null;
    }
    if (hadTimer || showSavedToast || pendingSaveRef.current !== null) {
      await persistPrefs(latestPrefsRef.current, !showSavedToast);
    } else if (saveInFlightRef.current) {
      await drainPrefsSaveQueue();
    }
  }

  function updateMoonlight<K extends keyof MoonlightClientPrefs>(
    key: K,
    val: MoonlightClientPrefs[K],
    debounced = false,
  ) {
    const next: ClientAppPrefs = {
      ...latestPrefsRef.current,
      moonlight: { ...latestPrefsRef.current.moonlight, [key]: val },
    };
    latestPrefsRef.current = next;
    setPrefs(next);
    if (debounced) {
      if (settingsSaveTimerRef.current !== null) {
        window.clearTimeout(settingsSaveTimerRef.current);
      }
      settingsSaveTimerRef.current = window.setTimeout(() => {
        settingsSaveTimerRef.current = null;
        void persistPrefs(latestPrefsRef.current, true);
      }, 180);
    } else {
      void persistPrefs(next, true);
    }
  }

  async function handleConnect(devId: string, pw: string, quickConnect: boolean) {
    const originDraftId = activeDraftId;
    setDraftConnecting(originDraftId, true);
    if (!originDraftId) {
      homePendingConnectRef.current = true;
      homeConnectTabIdRef.current = null;
    }
    try {
      // Ensure any pending slider/toggle save finishes before launching stream.
      await flushPendingSettingsSave(false);
      (document.activeElement as HTMLElement | null)?.blur?.();
      const info = await invoke<ClientSessionInfo>("connect_device", {
        deviceId: devId,
        sessionPassword: pw,
        sameAccountQuickConnect: quickConnect,
      });
      if (originDraftId) {
        setDraftTabs((prev) => prev.filter((d) => d.id !== originDraftId));
        setActiveDraftId((cur) => (cur === originDraftId ? null : cur));
      } else {
        homeConnectTabIdRef.current = info.tab_id;
      }
      showToast(`${tr(latestPrefsRef.current.language, "activeSession")} ${info.host_name}`);
    } catch (e) {
      if (!originDraftId) {
        homePendingConnectRef.current = false;
        homeConnectTabIdRef.current = null;
      }
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    } finally {
      setDraftConnecting(originDraftId, false);
    }
  }

  async function handleConnectHistory(devId: string, formattedId: string) {
    const originDraftId = activeDraftId;
    setDraftConnecting(originDraftId, true);
    if (!originDraftId) {
      homePendingConnectRef.current = true;
      homeConnectTabIdRef.current = null;
    }
    try {
      await flushPendingSettingsSave(false);
      (document.activeElement as HTMLElement | null)?.blur?.();
      const info = await invoke<ClientSessionInfo>("connect_history_device", {
        deviceId: devId,
      });
      if (originDraftId) {
        setDraftTabs((prev) => prev.filter((d) => d.id !== originDraftId));
        setActiveDraftId((cur) => (cur === originDraftId ? null : cur));
      } else {
        homeConnectTabIdRef.current = info.tab_id;
      }
      showToast(`${tr(latestPrefsRef.current.language, "activeSession")} ${info.host_name}`);
    } catch (e) {
      if (!originDraftId) {
        homePendingConnectRef.current = false;
        homeConnectTabIdRef.current = null;
      }
      showToast(localizeError(latestPrefsRef.current.language, e), true);
      if (originDraftId) {
        setDraftTabs((prev) =>
          prev.map((d) =>
            d.id === originDraftId ? { ...d, targetId: formattedId, targetPw: "" } : d,
          ),
        );
      } else {
        setHomeTargetId(formattedId);
        setHomeTargetPw("");
      }
      window.setTimeout(() => pwInputRef.current?.focus(), 60);
    } finally {
      setDraftConnecting(originDraftId, false);
    }
  }

  function handleFillHistoryId(formattedId: string) {
    setTargetId(formattedId);
    setTargetPw("");
    window.setTimeout(() => pwInputRef.current?.focus(), 30);
  }

  async function handleRemoveHistory(devId: string) {
    try {
      await invoke("remove_history_item", { deviceId: devId });
      setHistory((prev) => prev.filter((item) => item.device_id !== devId));
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    }
  }

  async function handleClearHistory() {
    try {
      await invoke("clear_history");
      setHistory([]);
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    }
  }

  async function handleSelectTab(tabId: string | null) {
    try {
      if (tabId !== null) {
        if (settingsSaveTimerRef.current !== null) {
          await flushPendingSettingsSave(false);
        }
        setSettingsOpen(false);
        setActiveDraftId(null);
        // Release WebView2 focus before iremote-core WS_CHILD acquires Win32 keyboard focus
        (document.activeElement as HTMLElement | null)?.blur?.();
      }
      await invoke("select_tab", { tabId });
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    }
  }

  async function handleNewTab() {
    const nextId = `draft-${++draftSeqRef.current}`;
    const nextDraft: DraftTab = {
      id: nextId,
      targetId: "",
      targetPw: "",
      connecting: false,
    };
    setDraftTabs((prev) => [...prev, nextDraft]);
    setActiveDraftId(nextId);
    setSettingsOpen(false);
    try {
      await invoke("select_tab", { tabId: null });
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    }
  }

  async function handleSelectDraft(draftId: string) {
    setActiveDraftId(draftId);
    setSettingsOpen(false);
    if (activeTabId !== null) {
      try {
        await invoke("select_tab", { tabId: null });
      } catch (e) {
        showToast(localizeError(latestPrefsRef.current.language, e), true);
      }
    }
  }

  async function handleCloseDraft(draftId: string) {
    const remaining = draftTabs.filter((d) => d.id !== draftId);
    setDraftTabs(remaining);
    if (activeDraftId === draftId) {
      if (remaining.length > 0) {
        setActiveDraftId(remaining[remaining.length - 1].id);
      } else {
        setActiveDraftId(null);
        if (sessions.length > 0) {
          await handleSelectTab(sessions[sessions.length - 1].tab_id);
        }
      }
    }
  }

  async function handleCloseTab(tabId: string) {
    if (closingTabs[tabId]) return;
    setClosingTabs((prev) => ({ ...prev, [tabId]: true }));
    try {
      await invoke("close_tab", { tabId });
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    } finally {
      setClosingTabs((prev) => {
        const next = { ...prev };
        delete next[tabId];
        return next;
      });
    }
  }

  async function handleDisconnect(tabId?: string) {
    if (sessionBusy) return;
    setSessionBusy(true);
    try {
      await invoke("disconnect_session", { tabId: tabId ?? null });
      clearTransferBanner();
    } catch (e) {
      showToast(localizeError(latestPrefsRef.current.language, e), true);
    } finally {
      setSessionBusy(false);
    }
  }

  const lang = prefs.language;
  const isDark = prefs.theme === "dark";
  const ml = prefs.moonlight;
  const relayEnabled = Boolean(prefs.relay_enabled);
  const relayServerUrl = prefs.relay_server_url ?? "";
  const relayBackupServers = prefs.relay_backup_servers ?? [];
  const gameModeOn = prefs.game_mode;
  const effectiveAllowGamepad = gameModeOn || ml.allow_gamepad;
  const activeSession = activeTabId
    ? (sessions.find((s) => s.tab_id === activeTabId) ?? null)
    : null;
  const viewingStream = activeTabId !== null && !settingsOpen;
  const hideTopBar = viewingStream && isFullscreen;
  const sliderPos = Math.round(mbpsToSliderPos(ml.bitrate_mbps));
  const bitratePct = mbpsToSliderPos(ml.bitrate_mbps);
  const trackBg = isDark ? "rgba(255,255,255,0.14)" : "rgba(15,23,42,0.14)";
  const sliderBg = `linear-gradient(90deg, #10c464 0%, #10c464 ${bitratePct}%, ${trackBg} ${bitratePct}%, ${trackBg} 100%)`;

  // Sync embedded WS_CHILD viewport bounds whenever the container or window resizes/maximizes.
  useEffect(() => {
    if (!viewingStream) return;
    let rafId: number | null = null;
    const triggerSync = () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        rafId = null;
        const rect = viewportHostRef.current?.getBoundingClientRect();
        const dpr = window.devicePixelRatio || 1;
        const topPx = rect && !isFullscreen ? Math.round(rect.top * dpr) : null;
        void invoke("sync_viewport_bounds", { topPx }).catch(() => {});
      });
    };
    const el = viewportHostRef.current;
    const ro = el ? new ResizeObserver(triggerSync) : null;
    if (el && ro) ro.observe(el);
    window.addEventListener("resize", triggerSync);
    triggerSync();
    return () => {
      if (rafId !== null) window.cancelAnimationFrame(rafId);
      ro?.disconnect();
      window.removeEventListener("resize", triggerSync);
    };
  }, [viewingStream, activeTabId, isFullscreen]);

  if (!boot) return null;

  const draftTabViews = draftTabs.map((d) => ({
    id: d.id,
    label: tr(lang, "newTabLabel"),
  }));

  return (
    <div className={`${isDark ? "theme-dark" : "theme-light"} os-${boot.os_family} h-full w-full`}>
      <div className="app-shell h-full w-full flex flex-col overflow-hidden">
        {!hideTopBar && (
          <TopBar
            isHost={false}
            appTitle="iRemote"
            appVersion={boot.version}
            settingsTitle={tr(lang, "settingsClientTitle")}
            settingsOpen={settingsOpen}
            tabs={sessions}
            draftTabs={draftTabViews}
            activeTabId={activeTabId}
            activeDraftId={activeDraftId}
            onSelectTab={(id) => void handleSelectTab(id)}
            onCloseTab={(id) => void handleCloseTab(id)}
            onSelectDraft={(id) => void handleSelectDraft(id)}
            onCloseDraft={(id) => void handleCloseDraft(id)}
            onNewTab={() => void handleNewTab()}
            username={username}
            hideAccount={!relayEnabled}
            lang={lang}
            theme={prefs.theme}
            onOpenSettings={() => {
              if (activeTabId !== null) {
                void handleSelectTab(null);
              }
              setSettingsOpen(true);
            }}
            onCloseSettings={() => {
              flushPendingSettingsSave(false);
              setSettingsOpen(false);
            }}
            onToggleTheme={() =>
              void patchQuickPref({ theme: isDark ? "light" : "dark" })
            }
            onToggleLang={() =>
              void patchQuickPref({ language: lang === "vi" ? "en" : "vi" })
            }
            onLogin={async (u, p, totp) => {
              const loggedUser = await invoke<string>("login", {
                username: u,
                password: p,
                totpCode: totp || null,
              });
              setUsername(loggedUser);
              await refreshDevices(true);
            }}
              onLogout={async () => {
              refreshSeqRef.current += 1;
              await invoke("logout");
              setUsername(null);
              setDevices([]);
              setSessions([]);
              setDraftTabs([]);
              setActiveDraftId(null);
              setActiveTabId(null);
              setIsFullscreen(false);
              clearTransferBanner();
              await refreshDevices(false);
            }}
          />
        )}

        {/* File Transfer Progress Banner */}
        {transfer && !viewingStream && (
          <div className="fixed bottom-4 left-5 z-50 popover-card px-4 py-2.5 rounded-[12px] text-[12.5px] font-semibold max-w-[400px] space-y-1.5">
            <div className="flex items-center justify-between gap-3">
              <span
                className={
                  transfer.error
                    ? "text-rose-500 truncate"
                    : transfer.cancelled
                      ? "text-amber-400 truncate"
                      : "text-emerald-400 truncate"
                }
              >
                {transfer.error
                  ? transfer.error
                  : transfer.cancelled
                    ? tr(lang, "transferCancelled")
                    : transfer.done
                      ? `${transfer.direction === "recv" ? tr(lang, "transferReady") : tr(lang, "transferSent")}: ${transfer.label}`
                      : `${transfer.direction === "recv" ? tr(lang, "transferReceiving") : tr(lang, "transferSending")}: ${transfer.label}`}
              </span>
              <div className="flex items-center gap-2 shrink-0">
                {!transfer.error && !transfer.cancelled && (
                  <span className="mono-num muted">
                    {transfer.total_bytes > 0
                      ? `${Math.min(100, Math.round((transfer.transferred_bytes / transfer.total_bytes) * 100))}%`
                      : "100%"}
                    {transfer.speed_mbps > 0.05 ? ` · ${transfer.speed_mbps.toFixed(1)} MB/s` : ""}
                  </span>
                )}
                {!transfer.error && !transfer.done && (
                  <button
                    type="button"
                    onClick={() =>
                      void invoke("cancel_file_transfer", {
                        tabId: transfer.tab_id ?? activeTabId ?? null,
                      })
                    }
                    className="h-[22px] px-2 rounded-[7px] text-[11.5px] font-bold bg-rose-500/20 text-rose-400 hover:bg-rose-500/35 cursor-pointer transition"
                  >
                    {tr(lang, "cancelBtn")}
                  </button>
                )}
              </div>
            </div>
            {!transfer.error && !transfer.done && transfer.total_bytes > 0 && (
              <div className="w-full h-1.5 rounded-full bg-current/15 overflow-hidden">
                <div
                  className="h-full bg-emerald-400 transition-all duration-150"
                  style={{
                    width: `${Math.min(100, (transfer.transferred_bytes / transfer.total_bytes) * 100)}%`,
                  }}
                />
              </div>
            )}
          </div>
        )}

        {/* Toast Banner */}
        {toast && !viewingStream && (
          <div
            className={`fixed bottom-4 right-5 z-50 popover-card px-4 py-2 rounded-[12px] text-[13px] font-semibold ${
              toast.err ? "text-rose-500" : "text-emerald-400"
            }`}
          >
            {toast.msg}
          </div>
        )}

        {viewingStream ? (
            <div
              ref={viewportHostRef}
              className={`flex-1 relative flex items-center justify-center ${isFullscreen ? "bg-black" : "bg-[#0b0e16]"}`}
            >
              {activeSession && !streamStages[activeSession.tab_id]?.ready && (() => {
                const st = streamStages[activeSession.tab_id] ?? { pct: 10, stage: "init", ready: false };
                return (
                  <div className="flex flex-col items-center gap-4 px-8 py-7 rounded-[18px] bg-[#111524]/95 border border-white/10 shadow-[0_18px_48px_rgba(0,0,0,0.55)] w-[360px] max-w-[90%]">
                    <div className="w-10 h-10 rounded-full border-[3px] border-emerald-500/25 border-t-emerald-400 animate-spin" />
                    <div className="text-center space-y-1 min-w-0 w-full">
                      <div className="text-[14.5px] font-bold text-white truncate">
                        {tr(lang, "activeSession")} {activeSession.host_name}
                      </div>
                      <div className="text-[12.5px] text-slate-300 flex items-center justify-center gap-2">
                        <span className="truncate">{tr(lang, stageKeyToI18n(st.stage))}</span>
                        <span className="mono-num text-emerald-400 font-bold shrink-0">{st.pct}%</span>
                      </div>
                    </div>
                    <div className="w-full h-1.5 rounded-full bg-white/10 overflow-hidden">
                      <div
                        className="h-full rounded-full bg-emerald-400 transition-all duration-300 ease-out"
                        style={{ width: `${Math.max(8, Math.min(100, st.pct))}%` }}
                      />
                    </div>
                    <button
                      type="button"
                      disabled={sessionBusy}
                      onClick={() => void handleDisconnect(activeSession.tab_id)}
                      className="h-[32px] px-4 rounded-[9px] text-[12.5px] font-semibold bg-white/8 text-slate-200 hover:bg-rose-500/25 hover:text-rose-300 cursor-pointer transition disabled:opacity-50"
                    >
                      {tr(lang, "cancelBtn")}
                    </button>
                  </div>
                );
              })()}
            </div>
        ) : (
        <main
          className={
            !settingsOpen
              ? "flex-1 px-10 pt-2 pb-6 flex flex-col min-h-0 overflow-hidden"
              : "flex-1 px-10 pt-3 pb-8 overflow-y-auto"
          }
        >
          {!settingsOpen ? (
            <div className="max-w-[920px] w-full mx-auto flex-1 flex flex-col gap-5 min-h-0">
              {/* Card 1: Quick Connect + Game Mode + Display Mode */}
              <section className="glass-card rounded-[16px] p-5 space-y-4 shrink-0">
                <div className="flex items-center justify-end gap-4">
                  <div className="flex items-center gap-3">
                    <span
                      className={`text-[13px] font-bold ${
                        prefs.game_mode ? "text-emerald-400" : "muted"
                      }`}
                    >
                      {tr(lang, "gameMode")}
                    </span>
                    <ToggleSwitch
                      checked={prefs.game_mode}
                      onChange={(next) => {
                        void persistPrefs({ ...latestPrefsRef.current, game_mode: next }, true);
                      }}
                    />
                  </div>
                </div>

                <div className="grid grid-cols-12 gap-3">
                  <input
                    value={targetId}
                    onChange={(e) => setTargetId(formatIdOrHostInput(e.target.value))}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !connecting) {
                        void handleConnect(targetId, targetPw, false);
                      }
                    }}
                    placeholder={!relayEnabled ? tr(lang, "idOrIpPh") : tr(lang, "idPh")}
                    className="field field-bold-ph col-span-5 h-[44px] px-4 rounded-[10px] text-[15px] font-bold mono-num tracking-wider"
                  />
                  <input
                    ref={pwInputRef}
                    type="password"
                    value={targetPw}
                    onChange={(e) => setTargetPw(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter" && !connecting) {
                        void handleConnect(targetId, targetPw, false);
                      }
                    }}
                    placeholder={tr(lang, "pwPh")}
                    className="field field-bold-ph col-span-4 h-[44px] px-4 rounded-[10px] text-[15px] font-bold mono-num tracking-wider"
                  />
                  <button
                    type="button"
                    disabled={connecting}
                    onClick={() => void handleConnect(targetId, targetPw, false)}
                    className="btn-primary col-span-3 h-[44px] rounded-[10px] text-[14px] cursor-pointer transition"
                  >
                    {connecting ? tr(lang, "connecting") : tr(lang, "connectBtn")}
                  </button>
                </div>

                {/* Display Mode right on Home before connecting */}
                <div className="pt-1 flex items-center justify-between gap-4">
                  <span className="text-[13px] font-semibold muted">
                    {tr(lang, "displayMode")}
                  </span>
                  <div className="seg-wrap p-1 rounded-[10px] inline-flex items-center gap-1 text-[13px]">
                    {(
                      [
                        ["fullscreen", "dmFull"],
                        ["borderless", "dmBorderless"],
                        ["windowed", "dmWindowed"],
                      ] as const
                    ).map(([val, labelKey]) => (
                      <button
                        key={val}
                        type="button"
                        onClick={() => {
                          const cur = latestPrefsRef.current;
                          const next = {
                            ...cur,
                            moonlight: { ...cur.moonlight, display_mode: val },
                          };
                          void persistPrefs(next, true);
                        }}
                        className={`${
                          ml.display_mode === val ? "seg-active" : "seg-idle"
                        } px-3.5 py-1 rounded-[8px] cursor-pointer transition`}
                      >
                        {tr(lang, labelKey)}
                      </button>
                    ))}
                  </div>
                </div>
              </section>

              {/* Card 2 Split: Account Devices (Left) | External Connection History (Right) */}
              <div className="grid grid-cols-2 gap-5 items-stretch flex-1 min-h-0">
                {/* Left Column: Account Devices */}
                <section className="glass-card rounded-[16px] p-5 flex flex-col gap-3.5 min-w-0 min-h-0">
                  <div className="flex items-center justify-between gap-2 shrink-0">
                    <h2 className="text-[15px] font-bold tracking-tight shrink-0">
                      {tr(lang, "accountDevices")}
                    </h2>
                    <div className="flex items-center gap-2.5 text-[11.5px] font-semibold muted">
                      <span className="flex items-center gap-1">
                        <span className="w-2 h-2 rounded-full dot-lan" />
                        <span>{tr(lang, "dotLan")}</span>
                      </span>
                      <span className="flex items-center gap-1">
                        <span className="w-2 h-2 rounded-full dot-relay" />
                        <span>Relay</span>
                      </span>
                      <button
                        type="button"
                        onClick={() => void refreshDevices(true)}
                        className="util-btn h-[26px] w-[26px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                        title={tr(lang, "refreshTip")}
                      >
                        <RefreshIcon spinning={refreshing} />
                      </button>
                    </div>
                  </div>

                  {devices.length === 0 ? (
                    <div className="glass-sub rounded-[12px] px-4 py-6 text-center text-[13px] font-medium muted flex-1 flex items-center justify-center">
                      {!username
                        ? discoverLocalOn
                          ? tr(lang, "noLocalDevices")
                          : tr(lang, "localDiscoverOffHint")
                        : tr(lang, "noDevices")}
                    </div>
                  ) : (
                    <div className="space-y-2.5 flex-1 overflow-y-auto pr-1 min-h-0">
                      {devices.map((d) => {
                        const offline = d.status_kind === "offline";
                        const needsPw = Boolean(d.requires_password);
                        const isLocalBadge = Boolean(d.is_local ?? needsPw);
                        const dotClass =
                          d.status_kind === "lan"
                            ? "dot-lan"
                            : d.status_kind === "relay"
                              ? "dot-relay"
                              : "dot-offline";
                        const tip =
                          d.status_kind === "lan"
                            ? tr(lang, "tipLan")
                            : d.status_kind === "relay"
                              ? tr(lang, "tipRelay")
                              : tr(lang, "tipOffline");
                        return (
                          <div
                            key={d.device_id}
                            className="glass-sub rounded-[12px] px-3.5 py-2.5 flex items-center justify-between gap-3"
                          >
                            <div className="flex items-center gap-2.5 min-w-0">
                              <span
                                className={`w-2.5 h-2.5 rounded-full ${dotClass} shrink-0`}
                                title={tip}
                              />
                              <div className="min-w-0">
                                <div className="flex items-center gap-1.5 min-w-0">
                                  <span
                                    className={`text-[14px] font-bold truncate ${
                                      offline ? "offline-txt" : ""
                                    }`}
                                  >
                                    {d.name}
                                  </span>
                                  {isLocalBadge && (
                                    <span className="badge-neutral text-[10.5px] font-bold px-2 py-0.5 rounded-full shrink-0">
                                      {tr(lang, "localBadge")}
                                    </span>
                                  )}
                                </div>
                                <div className="text-[11.5px] mono-num note-txt truncate">
                                  {d.device_id_formatted || formatGroupedId(d.device_id)}
                                </div>
                              </div>
                            </div>
                            <button
                              type="button"
                              disabled={offline || connecting}
                              onClick={() => {
                                if (needsPw) {
                                  const savedHist = history.find(
                                    (h) => h.device_id === d.device_id && h.has_saved_password,
                                  );
                                  if (savedHist) {
                                    void handleConnectHistory(
                                      d.device_id,
                                      d.device_id_formatted || formatGroupedId(d.device_id),
                                    );
                                    return;
                                  }
                                  const curDigits = targetId.replace(/\D/g, "");
                                  const sameTarget =
                                    curDigits === d.device_id ||
                                    (Boolean(d.direct_ip) && targetId.trim() === d.direct_ip);
                                  if (sameTarget && targetPw.trim().length > 0) {
                                    void handleConnect(d.device_id, targetPw, false);
                                  } else {
                                    handleFillHistoryId(
                                      d.device_id_formatted || formatGroupedId(d.device_id),
                                    );
                                  }
                                } else {
                                  void handleConnect(d.device_id, "", true);
                                }
                              }}
                              className={
                                offline
                                  ? "btn-disabled h-[34px] px-4 rounded-[10px] text-[13px] shrink-0"
                                  : "btn-primary h-[34px] px-4 rounded-[10px] text-[13px] cursor-pointer shrink-0 transition"
                              }
                            >
                              {tr(lang, "connectBtn")}
                            </button>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>

                {/* Right Column: External Connection History (non-account hosts only) */}
                <section className="glass-card rounded-[16px] p-5 flex flex-col gap-3.5 min-w-0 min-h-0">
                  <div className="flex items-center justify-between gap-2 shrink-0">
                    <h2 className="text-[15px] font-bold tracking-tight shrink-0">
                      {tr(lang, "historyTitle")}
                    </h2>
                    {history.length > 0 && (
                      <button
                        type="button"
                        onClick={() => void handleClearHistory()}
                        className="util-btn h-[26px] px-2.5 rounded-[8px] text-[11.5px] cursor-pointer transition"
                      >
                        {tr(lang, "clearHistory")}
                      </button>
                    )}
                  </div>

                  {history.length === 0 ? (
                    <div className="glass-sub rounded-[12px] px-4 py-6 text-center text-[13px] font-medium muted flex-1 flex items-center justify-center">
                      {tr(lang, "noHistory")}
                    </div>
                  ) : (
                    <div className="space-y-2.5 flex-1 overflow-y-auto pr-1 min-h-0">
                      {history.map((h) => {
                        const offline = h.status_kind === "offline";
                        const dotClass =
                          h.status_kind === "lan"
                            ? "dot-lan"
                            : h.status_kind === "relay"
                              ? "dot-relay"
                              : "dot-offline";
                        const tip =
                          h.status_kind === "lan"
                            ? tr(lang, "tipLan")
                            : h.status_kind === "relay"
                              ? tr(lang, "tipRelay")
                              : tr(lang, "tipOffline");
                        return (
                          <div
                            key={h.device_id}
                            className="glass-sub rounded-[12px] px-3.5 py-2.5 flex items-center justify-between gap-2.5"
                          >
                            <div
                              className="flex items-center gap-2.5 min-w-0 cursor-pointer"
                              onClick={() => {
                                if (!h.has_saved_password) {
                                  handleFillHistoryId(h.device_id_formatted);
                                }
                              }}
                            >
                              <span
                                className={`w-2.5 h-2.5 rounded-full ${dotClass} shrink-0`}
                                title={tip}
                              />
                              <div className="min-w-0">
                                <div className="flex items-center gap-1.5 min-w-0">
                                  <span
                                    className={`text-[13.5px] font-bold truncate ${
                                      offline ? "offline-txt" : ""
                                    }`}
                                  >
                                    {h.host_name}
                                  </span>
                                  {h.has_saved_password && (
                                    <span
                                      className="version-accent"
                                      title={tr(lang, "savedPwTip")}
                                    >
                                      <KeyIcon />
                                    </span>
                                  )}
                                </div>
                                <div className="text-[11.5px] mono-num note-txt truncate">
                                  {h.device_id_formatted}
                                </div>
                              </div>
                            </div>

                            <div className="flex items-center gap-1.5 shrink-0">
                              {h.has_saved_password ? (
                                <button
                                  type="button"
                                  disabled={offline || connecting}
                                  onClick={() =>
                                    void handleConnectHistory(
                                      h.device_id,
                                      h.device_id_formatted,
                                    )
                                  }
                                  className={
                                    offline
                                      ? "btn-disabled h-[32px] px-3.5 rounded-[10px] text-[12.5px] shrink-0"
                                      : "btn-primary h-[32px] px-3.5 rounded-[10px] text-[12.5px] cursor-pointer shrink-0 transition"
                                  }
                                >
                                  {tr(lang, "connectBtn")}
                                </button>
                              ) : (
                                <button
                                  type="button"
                                  onClick={() => handleFillHistoryId(h.device_id_formatted)}
                                  className="util-btn h-[32px] px-3 rounded-[10px] text-[12.5px] cursor-pointer shrink-0 transition"
                                >
                                  {tr(lang, "fillIdBtn")}
                                </button>
                              )}
                              <button
                                type="button"
                                onClick={() => void handleRemoveHistory(h.device_id)}
                                className="win-btn h-[28px] w-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition opacity-70 hover:opacity-100"
                                title={tr(lang, "removeItemTip")}
                              >
                                <CloseIcon />
                              </button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>
              </div>

              {/* Card 3: Relay Server (Manual Primary + Backup Submenu) */}
              <RelaySection
                lang={lang}
                enabled={relayEnabled}
                serverUrl={relayServerUrl}
                backupServers={relayBackupServers}
                onToggleEnabled={(next) => {
                  const cur = latestPrefsRef.current;
                  void persistPrefs(
                    {
                      ...cur,
                      relay_enabled: next,
                    },
                    true,
                  ).then(() => refreshDevices(true));
                }}
                onSavePrimary={(url, nextBackups) => {
                  void persistPrefs(
                    {
                      ...latestPrefsRef.current,
                      relay_server_url: url,
                      ...(nextBackups !== undefined ? { relay_backup_servers: nextBackups } : {}),
                    },
                    false,
                  ).then(() => refreshDevices(true));
                }}
                onChangeBackups={(nextBackups) => {
                  void persistPrefs(
                    { ...latestPrefsRef.current, relay_backup_servers: nextBackups },
                    true,
                  ).then(() => refreshDevices(true));
                }}
                onNotify={showToast}
              />
            </div>
          ) : (
            /* ==================== SETTINGS: iRemote (4 LOGICAL GROUPS) ==================== */
            <div className="max-w-[760px] mx-auto space-y-5 pb-4">
              {/* GROUP 1: VIDEO & AUDIO */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secVideoAudio")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div className="px-5 py-4 space-y-3">
                    <div className="flex items-center justify-between gap-3">
                      <span className="text-[14px] font-bold">Bitrate</span>
                      <span className="text-[15px] mono-num font-bold text-emerald-400">
                        {ml.bitrate_mbps} Mbps
                      </span>
                    </div>
                    <input
                      type="range"
                      min={0}
                      max={100}
                      step={1}
                      value={sliderPos}
                      onChange={(e) =>
                        updateMoonlight("bitrate_mbps", sliderPosToMbps(Number(e.target.value)), true)
                      }
                      onPointerUp={() => flushPendingSettingsSave(false)}
                      onKeyUp={() => flushPendingSettingsSave(false)}
                      onBlur={() => flushPendingSettingsSave(false)}
                      style={{ background: sliderBg }}
                      className="bitrate-range"
                    />
                    <div className="relative h-[18px] text-[12px] mono-num font-semibold muted">
                      <span className="absolute left-0">5 Mbps</span>
                      <span className="absolute left-[25%] -translate-x-1/2">20 Mbps</span>
                      <span className="absolute left-[50%] -translate-x-1/2">60 Mbps</span>
                      <span className="absolute left-[75%] -translate-x-1/2">100 Mbps</span>
                      <span className="absolute right-0">150 Mbps</span>
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "decoder")}</span>
                    <div className="select-wrap">
                      <select
                        value={ml.video_decoder}
                        onChange={(e) => updateMoonlight("video_decoder", e.target.value)}
                        className="field"
                      >
                        <option value="auto">{tr(lang, "autoOpt")}</option>
                        <option value="hardware">{tr(lang, "hardwareOpt")}</option>
                        <option value="software">{tr(lang, "softwareOpt")}</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  {(boot.all_gpus?.length ?? 0) > 1 && (
                    <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                      <span className="text-[14px] font-bold">{tr(lang, "gpuSelect")}</span>
                      <div className="select-wrap">
                        <select
                          value={
                            ml.video_gpu && (boot.all_gpus ?? []).includes(ml.video_gpu)
                              ? ml.video_gpu
                              : ""
                          }
                          onChange={(e) => updateMoonlight("video_gpu", e.target.value)}
                          className="field max-w-[320px] truncate"
                        >
                          <option value="">{tr(lang, "autoOpt")}</option>
                          {(boot.all_gpus ?? []).map((gpu) => (
                            <option key={gpu} value={gpu}>
                              {gpu}
                            </option>
                          ))}
                        </select>
                        <ChevronDown />
                      </div>
                    </div>
                  )}

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">Codec</span>
                    <div className="select-wrap">
                      <select
                        value={ml.video_codec}
                        onChange={(e) => updateMoonlight("video_codec", e.target.value)}
                        className="field"
                      >
                        <option value="auto">{tr(lang, "autoOpt")}</option>
                        <option value="H.264">H.264</option>
                        <option value="HEVC">HEVC</option>
                        <option value="AV1">AV1</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "audioMode")}</span>
                    <div className="select-wrap">
                      <select
                        value={ml.audio_config}
                        onChange={(e) => updateMoonlight("audio_config", e.target.value)}
                        className="field"
                      >
                        <option value="stereo">Stereo</option>
                        <option value="5.1">5.1 Surround</option>
                        <option value="7.1">7.1 Surround</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "enableAudio")}</span>
                    <ToggleSwitch
                      checked={ml.enable_audio ?? true}
                      onChange={(v) => updateMoonlight("enable_audio", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "vsync")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">{tr(lang, "vsyncNote")}</div>
                    </div>
                    <ToggleSwitch
                      checked={ml.vsync}
                      onChange={(v) => updateMoonlight("vsync", v)}
                    />
                  </div>
                </div>
              </div>

              {/* GROUP 2: MOUSE & KEYBOARD */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secMouseKb")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      gameModeOn ? "linked-disabled" : ""
                    }`}
                  >
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "absMouse")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "absMouseNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={gameModeOn ? false : ml.absolute_mouse}
                      disabled={gameModeOn}
                      onChange={(v) => updateMoonlight("absolute_mouse", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "captureKeys")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "captureKeysNote")}
                      </div>
                    </div>
                    <div className="select-wrap">
                      <select
                        value={ml.capture_sys_keys}
                        onChange={(e) =>
                          updateMoonlight(
                            "capture_sys_keys",
                            e.target.value as "never" | "fullscreen" | "always",
                          )
                        }
                        className="field"
                      >
                        <option value="never">{tr(lang, "keysNever")}</option>
                        <option value="fullscreen">{tr(lang, "keysFullscreen")}</option>
                        <option value="always">{tr(lang, "keysAlways")}</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "touchTrackpad")}</span>
                    <ToggleSwitch
                      checked={ml.touch_trackpad}
                      onChange={(v) => updateMoonlight("touch_trackpad", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "swapMouse")}</span>
                    <ToggleSwitch
                      checked={ml.swap_mouse_buttons}
                      onChange={(v) => updateMoonlight("swap_mouse_buttons", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "revScroll")}</span>
                    <ToggleSwitch
                      checked={ml.reverse_scroll}
                      onChange={(v) => updateMoonlight("reverse_scroll", v)}
                    />
                  </div>
                </div>
              </div>

              {/* GROUP 3: GAMEPAD (Linked children follow effectiveAllowGamepad = Game Mode || allow_gamepad) */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secGamepad")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      gameModeOn ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "clientGamepad")}</span>
                    <ToggleSwitch
                      checked={effectiveAllowGamepad}
                      disabled={gameModeOn}
                      onChange={(v) => updateMoonlight("allow_gamepad", v)}
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !effectiveAllowGamepad ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "swapFace")}</span>
                    <ToggleSwitch
                      checked={ml.swap_face_buttons}
                      disabled={!effectiveAllowGamepad}
                      onChange={(v) => updateMoonlight("swap_face_buttons", v)}
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !effectiveAllowGamepad ? "linked-disabled" : ""
                    }`}
                  >
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "forcePad1")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "forcePad1Note")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={ml.force_gamepad_one}
                      disabled={!effectiveAllowGamepad}
                      onChange={(v) => updateMoonlight("force_gamepad_one", v)}
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !effectiveAllowGamepad ? "linked-disabled" : ""
                    }`}
                  >
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "padMouse")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "padMouseNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={ml.gamepad_mouse}
                      disabled={!effectiveAllowGamepad}
                      onChange={(v) => updateMoonlight("gamepad_mouse", v)}
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !effectiveAllowGamepad ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "bgPad")}</span>
                    <ToggleSwitch
                      checked={ml.background_gamepad}
                      disabled={!effectiveAllowGamepad}
                      onChange={(v) => updateMoonlight("background_gamepad", v)}
                    />
                  </div>
                </div>
              </div>

              {/* GROUP 4: INTERFACE & SYSTEM */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secUiSystem")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "discoverLocalLabel")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "discoverLocalNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={discoverLocalOn}
                      onChange={(v) =>
                        void persistPrefs(
                          { ...latestPrefsRef.current, discover_local_devices: v },
                          true,
                        ).then(() => refreshDevices(true))
                      }
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "clipboardLabel")}</span>
                    <ToggleSwitch
                      checked={ml.clipboard_sync}
                      onChange={(v) => updateMoonlight("clipboard_sync", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "keepAwake")}</span>
                    <ToggleSwitch
                      checked={ml.keep_awake}
                      onChange={(v) => updateMoonlight("keep_awake", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "connWarn")}</span>
                    <ToggleSwitch
                      checked={ml.show_connection_quality}
                      onChange={(v) => updateMoonlight("show_connection_quality", v)}
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "confWarn")}</span>
                    <ToggleSwitch
                      checked={ml.show_config_warnings}
                      onChange={(v) => updateMoonlight("show_config_warnings", v)}
                    />
                  </div>
                </div>
              </div>

              <div className="flex justify-end gap-2.5 pt-1">
                <button
                  type="button"
                  onClick={() =>
                    void persistPrefs({
                      ...latestPrefsRef.current,
                      discover_local_devices: true,
                      moonlight: DEFAULT_MOONLIGHT,
                    }).then(() => refreshDevices(true))
                  }
                  className="util-btn h-[40px] px-5 rounded-[10px] text-[14px] cursor-pointer transition"
                >
                  {tr(lang, "resetDef")}
                </button>
                <button
                  type="button"
                  onClick={() => {
                    void flushPendingSettingsSave(true).then(() => {
                      setSettingsOpen(false);
                    });
                  }}
                  className="btn-primary h-[40px] px-6 rounded-[10px] text-[14px] cursor-pointer transition"
                >
                  {tr(lang, "saveApply")}
                </button>
              </div>
            </div>
          )}
        </main>
        )}
      </div>
    </div>
  );
}
