import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ChevronDown, CopyIcon, EyeIcon, EyeOffIcon, RefreshIcon } from "./components/Icons";
import { RelaySection } from "./components/RelaySection";
import { ToggleSwitch, TopBar } from "./components/TopBar";
import { localizeError, tr } from "./i18n";
import {
  HostAppPrefs,
  HostBootstrap,
  HostRuntimeInfo,
  Lang,
  PasswordMode,
  SunshineHostSettings,
  TransferProgressEvent,
  VirtualDisplayConfig,
} from "./types";

const DEFAULT_VDD: VirtualDisplayConfig = {
  enabled: true,
  auto_activate_on_connect: true,
  always_use_virtual_display: false,
  width: 1920,
  height: 1080,
  refresh_rate: 60,
  bit_depth: 8,
  hdr_enabled: false,
  blank_physical_displays: false,
  auto_gather_windows: false,
};

const DEFAULT_SUNSHINE: SunshineHostSettings = {
  gpu_adapter: "",
  encoder: "auto",
  encode_profile: "low_latency",
  hevc_mode: 0,
  av1_mode: 0,
  fec_percentage: 20,
  minimum_fps_target: null,
  controller_enabled: false,
  gamepad_type: "auto",
};

const RES_PRESETS: Array<[string, number, number]> = [
  ["1280 × 720", 1280, 720],
  ["1920 × 1080", 1920, 1080],
  ["2560 × 1440", 2560, 1440],
  ["3840 × 2160", 3840, 2160],
];

const HZ_PRESETS = [30, 60, 90, 120, 144, 165, 240];

function getEncoderLabel(lang: Lang, enc: string): string {
  switch (enc) {
    case "auto":
      return tr(lang, "autoOpt");
    case "nvenc":
      return "NVENC";
    case "amdvce":
      return "AMD AMF";
    case "quicksync":
      return "QuickSync";
    case "software":
      return tr(lang, "softwareOpt");
    default:
      return enc;
  }
}

function inferEncoderForGpu(gpuName: string): string | null {
  const l = gpuName.trim().toLowerCase();
  if (!l) return null;
  if (
    l.includes("nvidia") ||
    l.includes("geforce") ||
    l.includes("rtx ") ||
    l.includes("gtx ") ||
    l.includes("quadro") ||
    l.includes("tesla")
  ) {
    return "nvenc";
  }
  if (l.includes("amd") || l.includes("radeon")) {
    return "amdvce";
  }
  if (l.includes("intel") || l.includes("arc") || l.includes("iris") || l.includes("uhd")) {
    return "quicksync";
  }
  return null;
}

const PERM_MASK = "********";

function shortenMultiGpuName(raw: string): string {
  let s = raw
    .replace(/\(R\)|\(TM\)/gi, "")
    .replace(/\s+Laptop\s+GPU\b/i, "")
    .replace(/\s+Graphics\b/i, "")
    .replace(/\s+Series\b/i, "")
    .replace(/\s+/g, " ")
    .trim();

  if (/nvidia|geforce/i.test(s)) {
    s = s.replace(/\bNVIDIA\s+GeForce\s+/i, "").replace(/\bNVIDIA\s+/i, "");
  } else if (/amd|radeon/i.test(s)) {
    s = s.replace(/\bAMD\s+Radeon\s+/i, "AMD ").replace(/\bRadeon\s+/i, "AMD ");
  } else if (/intel/i.test(s)) {
    s = s.replace(/\bIntel\s+/i, "Intel ");
  }

  s = s.replace(/\s+/g, " ").trim();
  return s || raw.trim();
}

function shortenCpuName(raw: string): string {
  const cleaned = raw
    .replace(/\(R\)|\(TM\)/gi, "")
    .replace(/\b\d+(st|nd|rd|th)\s+Gen\s+/i, "")
    .replace(/\s+CPU\s*@.*$/i, "")
    .replace(/\s+\d+-Core\s+Processor\b/i, "")
    .replace(/\s+Processor\b/i, "")
    .replace(/\s+/g, " ")
    .trim();
  return cleaned || raw.trim();
}

export function HostApp() {
  const [boot, setBoot] = useState<HostBootstrap | null>(null);
  const [prefs, setPrefs] = useState<HostAppPrefs>({
    theme: "light",
    language: "vi",
    auto_start: true,
    password_mode: "both",
    has_permanent_password: false,
    virtual_display: DEFAULT_VDD,
    sunshine: DEFAULT_SUNSHINE,
    relay_enabled: false,
    relay_server_url: "",
    relay_backup_servers: [],
  });
  const [runtime, setRuntime] = useState<HostRuntimeInfo | null>(null);
  const [username, setUsername] = useState<string | null>(null);
  const [settingsOpen, setSettingsOpen] = useState(false);

  const [permInput, setPermInput] = useState("");
  const [permEditing, setPermEditing] = useState(false);
  const [permVisible, setPermVisible] = useState(false);
  const [permInputVisible, setPermInputVisible] = useState(false);
  const [permRevealedValue, setPermRevealedValue] = useState<string | null>(null);
  const [permErr, setPermErr] = useState<string | null>(null);
  const [minFpsStr, setMinFpsStr] = useState("");
  const [spinningPw, setSpinningPw] = useState(false);
  const [savingPolicy, setSavingPolicy] = useState(false);
  const [transfer, setTransfer] = useState<TransferProgressEvent | null>(null);
  const [toast, setToast] = useState<{ msg: string; err: boolean } | null>(null);
  const transferTimerRef = useRef<number | null>(null);
  const toastTimerRef = useRef<number | null>(null);
  const regenInFlightRef = useRef(false);
  const policyInFlightRef = useRef(false);
  const savedPrefsRef = useRef<HostAppPrefs>(prefs);
  const settingsOpenRef = useRef(false);
  const saveInFlightRef = useRef(false);
  const pendingSaveRef = useRef<{
    prefs: HostAppPrefs;
    applyHardware: boolean;
    silent: boolean;
  } | null>(null);

  useEffect(() => {
    settingsOpenRef.current = settingsOpen;
  }, [settingsOpen]);

  const syncMinFpsInput = useCallback((p: HostAppPrefs) => {
    setMinFpsStr(
      p.sunshine.minimum_fps_target != null ? String(p.sunshine.minimum_fps_target) : "",
    );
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
      err ? 4200 : 2500,
    );
  }, []);

  useEffect(() => {
    void (async () => {
      try {
        const b = await invoke<HostBootstrap>("get_bootstrap");
        setBoot(b);
        savedPrefsRef.current = b.prefs;
        setPrefs(b.prefs);
        setRuntime(b.runtime);
        setUsername(b.username);
        syncMinFpsInput(b.prefs);
      } catch (e) {
        showToast(localizeError(savedPrefsRef.current.language, e), true);
      }
    })();

    const unlistenNav = listen<string>("navigate", (e) => {
      const open = e.payload === "settings";
      if (!open) {
        setPrefs(savedPrefsRef.current);
        syncMinFpsInput(savedPrefsRef.current);
      }
      setSettingsOpen(open);
    });
    const unlistenPrefs = listen<HostAppPrefs>("prefs-updated", (e) => {
      const prevSaved = savedPrefsRef.current;
      savedPrefsRef.current = e.payload;
      if (!settingsOpenRef.current) {
        setPrefs(e.payload);
        syncMinFpsInput(e.payload);
      } else {
        // Preserve unsaved Settings draft; only merge out-of-band top-level prefs (theme/lang/tray autostart/password_mode).
        setPrefs((draft) => ({
          ...draft,
          theme: e.payload.theme !== prevSaved.theme ? e.payload.theme : draft.theme,
          language: e.payload.language !== prevSaved.language ? e.payload.language : draft.language,
          auto_start: e.payload.auto_start !== prevSaved.auto_start ? e.payload.auto_start : draft.auto_start,
          password_mode: e.payload.password_mode,
        }));
      }
    });
    const unlistenRuntime = listen<HostRuntimeInfo>("host-runtime-updated", (e) => {
      setRuntime(e.payload);
    });
    const unlistenAuthExpired = listen("auth-expired", () => {
      setUsername(null);
      showToast(tr(savedPrefsRef.current.language, "errSessionExpired"), true);
      void invoke<HostBootstrap>("get_bootstrap")
        .then((b) => {
          setBoot(b);
          setRuntime(b.runtime);
          setUsername(b.username);
        })
        .catch(() => {});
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
      void unlistenNav.then((f) => f());
      void unlistenPrefs.then((f) => f());
      void unlistenRuntime.then((f) => f());
      void unlistenAuthExpired.then((f) => f());
      void unlistenTransfer.then((f) => f());
      if (transferTimerRef.current !== null) {
        window.clearTimeout(transferTimerRef.current);
      }
      if (toastTimerRef.current !== null) {
        window.clearTimeout(toastTimerRef.current);
      }
    };
  }, [showToast, syncMinFpsInput]);

  const [savingPrefs, setSavingPrefs] = useState(false);

  async function drainHostSaveQueue() {
    if (saveInFlightRef.current) return;
    saveInFlightRef.current = true;
    setSavingPrefs(true);
    try {
      while (pendingSaveRef.current !== null) {
        const job = pendingSaveRef.current;
        pendingSaveRef.current = null;
        const prevSaved = savedPrefsRef.current;
        const normalized: HostAppPrefs = {
          ...job.prefs,
          password_mode: prevSaved.password_mode,
        };
        try {
          const rt = await invoke<HostRuntimeInfo>("save_host_prefs", {
            prefs: normalized,
            applyHardware: job.applyHardware,
          });
          savedPrefsRef.current = normalized;
          setRuntime(rt);
          if (!job.silent && pendingSaveRef.current === null) {
            showToast(tr(normalized.language, "saved"));
          }
        } catch (e) {
          if (pendingSaveRef.current === null) {
            setPrefs(prevSaved);
            syncMinFpsInput(prevSaved);
          }
          showToast(localizeError(prevSaved.language, e), true);
        }
      }
    } finally {
      saveInFlightRef.current = false;
      setSavingPrefs(false);
    }
  }

  async function savePrefs(next: HostAppPrefs, applyHardware: boolean, silent = false) {
    const prevQueued = pendingSaveRef.current;
    const normalized: HostAppPrefs = {
      ...next,
      password_mode: prevQueued?.prefs.password_mode ?? savedPrefsRef.current.password_mode,
    };
    setPrefs(normalized);
    pendingSaveRef.current = {
      prefs: normalized,
      applyHardware: (prevQueued?.applyHardware ?? false) || applyHardware,
      silent: prevQueued ? prevQueued.silent && silent : silent,
    };
    await drainHostSaveQueue();
  }

  async function patchQuickPref(patch: Partial<Pick<HostAppPrefs, "theme" | "language">>) {
    const base = pendingSaveRef.current?.prefs ?? savedPrefsRef.current;
    const nextSaved: HostAppPrefs = { ...base, ...patch };
    setPrefs((draft) => ({ ...draft, ...patch }));
    const prevQueued = pendingSaveRef.current;
    pendingSaveRef.current = {
      prefs: nextSaved,
      applyHardware: prevQueued?.applyHardware ?? false,
      silent: prevQueued ? prevQueued.silent : true,
    };
    await drainHostSaveQueue();
  }

  async function handleCopy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      showToast(tr(prefs.language, "copied"));
    } catch {
      // ignore clipboard permissions error
    }
  }

  async function handleRegenPw() {
    if (regenInFlightRef.current) return;
    regenInFlightRef.current = true;
    setSpinningPw(true);
    try {
      const rt = await invoke<HostRuntimeInfo>("regenerate_temp_password");
      setRuntime(rt);
    } catch (e) {
      showToast(localizeError(prefs.language, e), true);
    } finally {
      regenInFlightRef.current = false;
      window.setTimeout(() => setSpinningPw(false), 450);
    }
  }

  async function handlePolicyChange(mode: PasswordMode, permPassword?: string) {
    if (policyInFlightRef.current) return;
    const isSavingPerm = permPassword !== undefined;
    // If user clicked Save while masked placeholder is untouched, preserve existing fixed password cleanly.
    if (isSavingPerm && !permEditing && runtime?.has_permanent_password) {
      policyInFlightRef.current = true;
      setSavingPolicy(true);
      setPermErr(null);
      try {
        const rt = await invoke<HostRuntimeInfo>("update_password_policy", {
          passwordMode: mode,
          permanentPassword: null,
        });
        setRuntime(rt);
        savedPrefsRef.current = { ...savedPrefsRef.current, password_mode: mode };
        setPrefs((prev) => ({ ...prev, password_mode: mode }));
        showToast(tr(prefs.language, "saved"));
      } catch (e) {
        showToast(localizeError(savedPrefsRef.current.language, e), true);
      } finally {
        policyInFlightRef.current = false;
        setSavingPolicy(false);
      }
      return;
    }

    const trimmedPerm = permPassword?.trim() ?? "";

    if (isSavingPerm) {
      if (trimmedPerm.length < 6) {
        const msg = tr(prefs.language, "permMinLenErr");
        setPermErr(msg);
        showToast(msg, true);
        return;
      }
    } else if (
      mode === "permanent_only" &&
      runtime &&
      !runtime.has_permanent_password &&
      trimmedPerm.length < 6
    ) {
      const msg = tr(prefs.language, "permRequiredForModeErr");
      setPermErr(msg);
      showToast(msg, true);
      return;
    }

    policyInFlightRef.current = true;
    setSavingPolicy(true);
    setPermErr(null);
    try {
      const rt = await invoke<HostRuntimeInfo>("update_password_policy", {
        passwordMode: mode,
        permanentPassword: isSavingPerm ? trimmedPerm : null,
      });
      setRuntime(rt);
      savedPrefsRef.current = { ...savedPrefsRef.current, password_mode: mode };
      setPrefs((prev) => ({ ...prev, password_mode: mode }));
      if (isSavingPerm) {
        setPermInput("");
        setPermEditing(false);
        setPermVisible(false);
        setPermInputVisible(false);
        setPermRevealedValue(null);
        showToast(tr(prefs.language, "saved"));
      }
    } catch (e) {
      const errText = localizeError(prefs.language, e);
      if (isSavingPerm) setPermErr(errText);
      showToast(errText, true);
    } finally {
      policyInFlightRef.current = false;
      setSavingPolicy(false);
    }
  }

  async function handleToggleRevealPerm() {
    if (permVisible) {
      setPermVisible(false);
      setPermRevealedValue(null);
      return;
    }
    try {
      const pw = await invoke<string | null>("get_permanent_password");
      if (pw && pw.length > 0) {
        setPermRevealedValue(pw);
        setPermVisible(true);
      } else {
        showToast(tr(prefs.language, "permLocalMissing"), true);
      }
    } catch (e) {
      showToast(localizeError(prefs.language, e), true);
    }
  }

  async function handleCopyPerm() {
    try {
      const pw = permRevealedValue ?? (await invoke<string | null>("get_permanent_password"));
      if (pw && pw.length > 0) {
        await handleCopy(pw);
      } else {
        showToast(tr(prefs.language, "permLocalMissing"), true);
      }
    } catch (e) {
      showToast(localizeError(prefs.language, e), true);
    }
  }

  if (!boot || !runtime) return null;

  const lang = prefs.language;
  const isDark = prefs.theme === "dark";
  const vdd = prefs.virtual_display;
  const sun = prefs.sunshine;
  const relayEnabled = Boolean(prefs.relay_enabled);
  const relayServerUrl = prefs.relay_server_url ?? "";
  const relayBackupServers = prefs.relay_backup_servers ?? [];

  const needLoginLock = Boolean(runtime.auth_required_hint && !username);
  const gpuList = runtime.all_gpus?.length
    ? runtime.all_gpus
    : runtime.gpu_name
      ? [runtime.gpu_name]
      : [];
  const selectedHostGpu =
    gpuList.length > 1 && sun.gpu_adapter && gpuList.includes(sun.gpu_adapter)
      ? sun.gpu_adapter
      : "";
  const allEncoders = runtime.available_encoders?.length
    ? runtime.available_encoders
    : ["auto", "software"];
  const selectedGpuExpectedEncoder = selectedHostGpu
    ? inferEncoderForGpu(selectedHostGpu)
    : null;
  const encoderOptions = selectedHostGpu
    ? allEncoders.filter(
        (enc) =>
          enc === "auto" ||
          enc === "software" ||
          (selectedGpuExpectedEncoder !== null && enc === selectedGpuExpectedEncoder),
      )
    : allEncoders;
  const gpuDisplay = gpuList.length ? gpuList.join(" | ") : "Auto";
  const gpuShortDisplay =
    gpuList.length === 0
      ? "Auto"
      : gpuList.length === 1
        ? gpuList[0]
        : gpuList.map(shortenMultiGpuName).join(" | ");
  const cpuRaw = runtime.cpu_name?.trim() || "";
  const cpuShort = cpuRaw ? shortenCpuName(cpuRaw) : "—";
  const ramDisplay = runtime.ram_gb && runtime.ram_gb > 0 ? `${runtime.ram_gb} GB` : "—";
  const osDisplay = runtime.os_version?.trim() || "—";
  const connTypeDisplay = runtime.connection_type?.trim() || "—";
  const vpnList = runtime.vpn_interfaces ?? [];
  const baseIp = runtime.lan_ip?.trim() || runtime.display_ip?.trim() || "";
  const ipLabel = vpnList.length > 0 ? ["IP", ...vpnList.map((v) => v.provider)].join(" | ") : "IP";
  const ipValue =
    vpnList.length > 0
      ? [baseIp, ...vpnList.map((v) => v.ip)].filter(Boolean).join(" | ") || "—"
      : baseIp || "Relay";
  const gpuLower = gpuDisplay.toLowerCase();
  const hasNv = gpuLower.includes("nvidia");
  const hasAmd = gpuLower.includes("amd") || gpuLower.includes("radeon");
  const hasIntel = gpuLower.includes("intel");
  const vendorCount = (hasNv ? 1 : 0) + (hasAmd ? 1 : 0) + (hasIntel ? 1 : 0);
  const gpuBadge =
    vendorCount > 1
      ? [hasNv ? "NVENC" : null, hasAmd ? "AMF" : null, hasIntel ? "QSV" : null]
          .filter(Boolean)
          .join(" · ")
      : hasNv
        ? "NVENC · NVIDIA"
        : hasAmd
          ? "AMF · AMD"
          : hasIntel
            ? "QSV · Intel"
            : "GPU";

  const statusBadge = runtime.running
    ? { text: tr(lang, "hostOnline"), tone: "accent" as const }
    : runtime.paused
      ? { text: tr(lang, "hostPaused"), tone: "amber" as const }
      : needLoginLock
        ? { text: tr(lang, "hostNeedLogin"), tone: "amber" as const }
        : runtime.last_error
          ? { text: tr(lang, "hostConnErr"), tone: "rose" as const }
          : { text: tr(lang, "hostOffline"), tone: "neutral" as const };

  const resValue = `${vdd.width}x${vdd.height}`;

  return (
    <div className={`${isDark ? "theme-dark" : "theme-light"} os-${boot.os_family} h-full w-full`}>
      <div className="app-shell h-full w-full flex flex-col overflow-hidden">
        <TopBar
          isHost={true}
          appTitle="iShine"
          appVersion={boot.version}
          settingsTitle={tr(lang, "settingsHostTitle")}
          settingsOpen={settingsOpen}
          statusBadge={statusBadge}
          username={username}
          hideAccount={!relayEnabled}
          lang={lang}
          theme={prefs.theme}
          onOpenSettings={() => setSettingsOpen(true)}
          onCloseSettings={() => {
            setPrefs(savedPrefsRef.current);
            syncMinFpsInput(savedPrefsRef.current);
            setSettingsOpen(false);
          }}
          onToggleTheme={() =>
            void patchQuickPref({ theme: isDark ? "light" : "dark" })
          }
          onToggleLang={() =>
            void patchQuickPref({ language: lang === "vi" ? "en" : "vi" })
          }
          onLogin={async (u, p, totp) => {
            const b = await invoke<HostBootstrap>("login", {
              username: u,
              password: p,
              totpCode: totp || null,
            });
            setUsername(b.username);
            setRuntime(b.runtime);
            savedPrefsRef.current = b.prefs;
            setPrefs(b.prefs);
            syncMinFpsInput(b.prefs);
            if (b.runtime.last_error) {
              showToast(localizeError(b.prefs.language, b.runtime.last_error), true);
            }
          }}
          onLogout={async () => {
            await invoke("logout");
            setUsername(null);
            setPermVisible(false);
            setPermRevealedValue(null);
            setPermInput("");
            setPermEditing(false);
            setPermErr(null);
            const b = await invoke<HostBootstrap>("get_bootstrap");
            savedPrefsRef.current = b.prefs;
            setPrefs(b.prefs);
            syncMinFpsInput(b.prefs);
            setRuntime(b.runtime);
          }}
        />

        {transfer && (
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
                    onClick={() => void invoke("cancel_file_transfer")}
                    className="h-[22px] px-2 rounded-[6px] text-[11.5px] font-bold bg-rose-500/20 text-rose-400 hover:bg-rose-500/35 cursor-pointer transition"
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

        {toast && (
          <div
            className={`fixed bottom-4 right-5 z-50 popover-card px-4 py-2 rounded-[12px] text-[13px] font-semibold ${
              toast.err ? "text-rose-500" : "text-emerald-400"
            }`}
          >
            {toast.msg}
          </div>
        )}

        <main
          className={
            !settingsOpen
              ? "flex-1 px-10 pt-2 pb-6 overflow-y-auto"
              : "flex-1 px-10 pt-3 pb-8 overflow-y-auto"
          }
        >
          {!settingsOpen ? (
            /* ==================== HOME: iShine (BALANCED 2 COLUMNS + RELAY BAR) ==================== */
            <div className="max-w-[920px] w-full mx-auto flex flex-col gap-4">
              <div className="grid grid-cols-2 gap-5 items-stretch">
                {/* Left Card: Host Identity + Compact Unified System Info Box */}
                <section className="glass-card rounded-[16px] p-5 flex flex-col gap-3 min-w-0">
                  <h2 className="text-[15px] font-bold tracking-tight shrink-0">
                    {tr(lang, "hostIdentity")}
                  </h2>

                  <div className="id-panel rounded-[12px] px-5 py-3.5 flex flex-col justify-center shrink-0">
                    <div className="text-[13px] font-semibold text-slate-200 mb-2">
                      {tr(lang, "deviceId")}
                    </div>
                    <div className="flex items-center justify-between gap-3">
                      <span className="text-[31px] font-bold mono-num tracking-wider leading-none text-white">
                        {runtime.device_id_formatted}
                      </span>
                      <button
                        type="button"
                        onClick={() => void handleCopy(runtime.device_id)}
                        className="h-[36px] px-3.5 rounded-[10px] bg-white/12 hover:bg-white/22 text-white text-[13px] font-semibold flex items-center gap-1.5 cursor-pointer transition shrink-0"
                      >
                        <CopyIcon />
                        <span>{tr(lang, "copy")}</span>
                      </button>
                    </div>
                  </div>

                  {/* Single Compact Info Frame (CPU + GPU + RAM + OS + Connection + IP/VPN + iShine) */}
                  <div className="glass-sub rounded-[12px] hairline-list text-[12.5px] shrink-0">
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">CPU</span>
                      <span className="mono-num font-bold truncate" title={cpuRaw || undefined}>
                        {cpuShort}
                      </span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">GPU</span>
                      <span className="mono-num font-bold text-emerald-400 truncate" title={gpuDisplay}>
                        {gpuShortDisplay}
                      </span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">RAM</span>
                      <span className="mono-num font-bold">{ramDisplay}</span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">OS</span>
                      <span className="mono-num font-bold truncate" title={osDisplay}>
                        {osDisplay}
                      </span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">{tr(lang, "connTypeLbl")}</span>
                      <span className="mono-num font-bold">{connTypeDisplay}</span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">{ipLabel}</span>
                      <span className="mono-num font-bold truncate" title={ipValue}>
                        {ipValue}
                      </span>
                    </div>
                    <div className="px-4 py-[5.5px] flex items-center justify-between gap-3">
                      <span className="muted font-semibold shrink-0">iShine</span>
                      <span
                        className={`mono-num font-bold flex items-center gap-1.5 ${
                          needLoginLock
                            ? "text-amber-500"
                            : runtime.sunshine_online
                              ? "text-emerald-400"
                              : runtime.sunshine_starting
                                ? "text-sky-400"
                                : "text-amber-400"
                        }`}
                      >
                        <span
                          className={`w-1.5 h-1.5 rounded-full ${
                            needLoginLock
                              ? "bg-amber-500"
                              : runtime.sunshine_online
                                ? "bg-emerald-400"
                                : runtime.sunshine_starting
                                  ? "bg-sky-400 animate-pulse"
                                  : "bg-amber-400"
                          }`}
                        />
                        {needLoginLock
                          ? tr(lang, "hostNeedLogin")
                          : runtime.sunshine_online
                            ? "ONLINE"
                            : runtime.sunshine_starting
                              ? tr(lang, "engineStarting")
                              : "OFFLINE"}
                      </span>
                    </div>
                  </div>
                  {!runtime.running && !runtime.paused && !needLoginLock && runtime.last_error && (
                    <div className="px-3 py-2 rounded-[10px] bg-rose-500/12 border border-rose-500/25 text-rose-500 text-[12px] font-semibold">
                      {localizeError(lang, runtime.last_error)}
                    </div>
                  )}
                </section>

              {/* Right Card: Access Passwords */}
              <section className="glass-card rounded-[16px] p-5 flex flex-col justify-between gap-4">
                <div className="space-y-4">
                  <div className="flex items-center justify-between gap-2">
                    <h2 className="text-[15px] font-bold tracking-tight">
                      {tr(lang, "accessSecurity")}
                    </h2>
                    {needLoginLock && (
                      <span className="text-[11.5px] font-semibold text-amber-600 dark:text-amber-400">
                        {tr(lang, "needLoginShort")}
                      </span>
                    )}
                  </div>

                  <div className={`space-y-1.5 ${needLoginLock ? "linked-disabled" : ""}`}>
                    <div className="seg-wrap p-1 rounded-[10px] grid grid-cols-3 gap-1 text-[13px]">
                      {(
                        [
                          ["both", "modeBoth"],
                          ["temporary_only", "modeTemp"],
                          ["permanent_only", "modePerm"],
                        ] as const
                      ).map(([mode, key]) => (
                        <button
                          key={mode}
                          type="button"
                          disabled={needLoginLock || savingPolicy}
                          onClick={() => void handlePolicyChange(mode)}
                          className={`${
                            prefs.password_mode === mode ? "seg-active" : "seg-idle"
                          } py-1.5 rounded-[8px] cursor-pointer transition`}
                        >
                          {tr(lang, key)}
                        </button>
                      ))}
                    </div>
                  </div>

                  {/* Random Password */}
                  <div
                    className={`glass-sub rounded-[12px] p-3.5 space-y-2 transition-opacity ${
                      needLoginLock || prefs.password_mode === "permanent_only" ? "linked-disabled" : ""
                    }`}
                  >
                    <div className="flex items-center justify-between">
                      <span className="text-[12.5px] font-semibold muted">
                        {tr(lang, "tempPw")}
                      </span>
                      <div className="flex items-center gap-1.5">
                        <button
                          type="button"
                          disabled={needLoginLock || spinningPw}
                          onClick={() => void handleRegenPw()}
                          className="util-btn h-[28px] w-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                          title={tr(lang, "regenerateTip")}
                        >
                          <RefreshIcon spinning={spinningPw} />
                        </button>
                        <button
                          type="button"
                          disabled={needLoginLock}
                          onClick={() => void handleCopy(runtime.temp_password)}
                          className="util-btn h-[28px] w-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                          title={tr(lang, "copy")}
                        >
                          <CopyIcon />
                        </button>
                      </div>
                    </div>
                    <div className="text-[22px] font-bold mono-num tracking-widest">
                      {runtime.temp_password}
                    </div>
                  </div>

                  {/* Permanent Password */}
                  <div
                    className={`glass-sub rounded-[12px] p-3.5 space-y-2 transition-opacity ${
                      needLoginLock || prefs.password_mode === "temporary_only" ? "linked-disabled" : ""
                    }`}
                  >
                    <div className="flex items-center justify-between gap-2">
                      <span className="text-[12.5px] font-semibold muted">
                        {tr(lang, "permPw")}
                      </span>
                      <div className="flex items-center gap-1.5">
                        {runtime.has_permanent_password && !permEditing ? (
                          <>
                            <button
                              type="button"
                              disabled={needLoginLock}
                              onClick={() => void handleToggleRevealPerm()}
                              className="util-btn h-[26px] w-[26px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                              title={permVisible ? tr(lang, "hidePw") : tr(lang, "showPw")}
                            >
                              {permVisible ? <EyeOffIcon /> : <EyeIcon />}
                            </button>
                            <button
                              type="button"
                              disabled={needLoginLock}
                              onClick={() => void handleCopyPerm()}
                              className="util-btn h-[26px] w-[26px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                              title={tr(lang, "copy")}
                            >
                              <CopyIcon />
                            </button>
                          </>
                        ) : permInput.length > 0 ? (
                          <button
                            type="button"
                            disabled={needLoginLock}
                            onMouseDown={(e) => e.preventDefault()}
                            onClick={() => setPermInputVisible((v) => !v)}
                            className="util-btn h-[26px] w-[26px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                            title={permInputVisible ? tr(lang, "hidePw") : tr(lang, "showPw")}
                          >
                            {permInputVisible ? <EyeOffIcon /> : <EyeIcon />}
                          </button>
                        ) : null}
                        <span
                          className={`${
                            runtime.has_permanent_password ? "badge-accent" : "badge-neutral"
                          } text-[11.5px] font-bold px-2 py-0.5 rounded-full`}
                        >
                          {runtime.has_permanent_password
                            ? tr(lang, "configured")
                            : tr(lang, "notConfigured")}
                        </span>
                      </div>
                    </div>
                    <div className="flex gap-2">
                      <input
                        type={
                          runtime.has_permanent_password && !permEditing
                            ? "text"
                            : permInputVisible
                              ? "text"
                              : "password"
                        }
                        disabled={needLoginLock}
                        value={
                          runtime.has_permanent_password && !permEditing
                            ? permVisible && permRevealedValue
                              ? permRevealedValue
                              : PERM_MASK
                            : permInput
                        }
                        onFocus={() => {
                          if (runtime.has_permanent_password && !permEditing) {
                            setPermEditing(true);
                            setPermVisible(false);
                            setPermInputVisible(false);
                            setPermRevealedValue(null);
                            setPermInput("");
                          }
                        }}
                        onBlur={() => {
                          if (runtime.has_permanent_password && permInput === "") {
                            setPermEditing(false);
                            setPermInputVisible(false);
                          }
                        }}
                        onChange={(e) => {
                          setPermEditing(true);
                          setPermVisible(false);
                          setPermRevealedValue(null);
                          setPermInput(e.target.value);
                          if (permErr) setPermErr(null);
                        }}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && !needLoginLock && !savingPolicy) {
                            void handlePolicyChange(prefs.password_mode, permInput);
                          }
                        }}
                        placeholder={tr(lang, "permPh")}
                        className="field flex-1 h-[38px] px-3 rounded-[10px] text-[13.5px] mono-num"
                      />
                      <button
                        type="button"
                        disabled={needLoginLock || savingPolicy}
                        onClick={() => void handlePolicyChange(prefs.password_mode, permInput)}
                        className="btn-primary h-[38px] px-4 rounded-[10px] text-[13.5px] cursor-pointer transition"
                      >
                        {tr(lang, "save")}
                      </button>
                    </div>
                    {needLoginLock && (
                      <div className="text-[12px] font-semibold text-amber-600 dark:text-amber-400 leading-snug">
                        {tr(lang, "permNeedLoginInline")}
                      </div>
                    )}
                    {permErr && (
                      <div className="text-[12px] font-semibold text-rose-500 leading-snug">
                        {permErr}
                      </div>
                    )}
                  </div>
                </div>
              </section>
              </div>

              {/* Card 3: Relay Server (Manual Primary + Backup Submenu) */}
              <RelaySection
                lang={lang}
                enabled={relayEnabled}
                serverUrl={relayServerUrl}
                backupServers={relayBackupServers}
                onToggleEnabled={(next) => {
                  const base = pendingSaveRef.current?.prefs ?? savedPrefsRef.current;
                  void savePrefs(
                    { ...base, relay_enabled: next },
                    false,
                    true,
                  );
                }}
                onSavePrimary={(url, nextBackups) => {
                  const base = pendingSaveRef.current?.prefs ?? savedPrefsRef.current;
                  void savePrefs(
                    {
                      ...base,
                      relay_server_url: url,
                      ...(nextBackups !== undefined ? { relay_backup_servers: nextBackups } : {}),
                    },
                    false,
                    false,
                  );
                }}
                onChangeBackups={(nextBackups) => {
                  const base = pendingSaveRef.current?.prefs ?? savedPrefsRef.current;
                  void savePrefs(
                    { ...base, relay_backup_servers: nextBackups },
                    false,
                    true,
                  );
                }}
                onNotify={showToast}
              />
            </div>
          ) : (
            /* ==================== SETTINGS: iShine (3 LOGICAL GROUPS) ==================== */
            <div className="max-w-[760px] mx-auto space-y-5 pb-4">
              {/* GROUP 1: VIRTUAL DISPLAY */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secVdd")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "vddEnable")}</span>
                    <ToggleSwitch
                      checked={vdd.enabled}
                      onChange={(v) =>
                        setPrefs((prev) => ({
                          ...prev,
                          virtual_display: {
                            ...prev.virtual_display,
                            enabled: v,
                            auto_activate_on_connect: v,
                          },
                        }))
                      }
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !vdd.enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "resolution")}</span>
                    <div className="select-wrap">
                      <select
                        value={resValue}
                        disabled={!vdd.enabled}
                        onChange={(e) => {
                          const [w, h] = e.target.value.split("x").map(Number);
                          setPrefs((prev) => ({
                            ...prev,
                            virtual_display: { ...prev.virtual_display, width: w, height: h },
                          }));
                        }}
                        className="field"
                      >
                        {RES_PRESETS.map(([label, w, h]) => (
                          <option key={label} value={`${w}x${h}`}>
                            {label}
                          </option>
                        ))}
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !vdd.enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "refreshRate")}</span>
                    <div className="select-wrap">
                      <select
                        value={vdd.refresh_rate}
                        disabled={!vdd.enabled}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            virtual_display: {
                              ...prev.virtual_display,
                              refresh_rate: Number(e.target.value),
                            },
                          }))
                        }
                        className="field"
                      >
                        {HZ_PRESETS.map((hz) => (
                          <option key={hz} value={hz}>
                            {hz} Hz
                          </option>
                        ))}
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !vdd.enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "colorMode")}</span>
                    <div className="seg-wrap p-1 rounded-[10px] inline-flex text-[13px]">
                      <button
                        type="button"
                        disabled={!vdd.enabled}
                        onClick={() =>
                          setPrefs((prev) => ({
                            ...prev,
                            virtual_display: {
                              ...prev.virtual_display,
                              hdr_enabled: false,
                            },
                          }))
                        }
                        className={`${
                          !vdd.hdr_enabled ? "seg-active" : "seg-idle"
                        } px-4 py-1.5 rounded-[8px] cursor-pointer transition`}
                      >
                        SDR
                      </button>
                      <button
                        type="button"
                        disabled={!vdd.enabled}
                        onClick={() =>
                          setPrefs((prev) => ({
                            ...prev,
                            virtual_display: {
                              ...prev.virtual_display,
                              bit_depth: 10,
                              hdr_enabled: true,
                            },
                          }))
                        }
                        className={`${
                          vdd.hdr_enabled ? "seg-active" : "seg-idle"
                        } px-4 py-1.5 rounded-[8px] cursor-pointer transition`}
                      >
                        HDR
                      </button>
                    </div>
                  </div>

                  {!vdd.hdr_enabled && (
                    <div
                      className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                        !vdd.enabled ? "linked-disabled" : ""
                      }`}
                    >
                      <span className="text-[14px] font-bold">{tr(lang, "bitDepth")}</span>
                      <div className="seg-wrap p-1 rounded-[10px] inline-flex text-[13px]">
                        <button
                          type="button"
                          disabled={!vdd.enabled}
                          onClick={() =>
                            setPrefs((prev) => ({
                              ...prev,
                              virtual_display: {
                                ...prev.virtual_display,
                                bit_depth: 8,
                                hdr_enabled: false,
                              },
                            }))
                          }
                          className={`${
                            vdd.bit_depth === 8 ? "seg-active" : "seg-idle"
                          } px-4 py-1.5 rounded-[8px] cursor-pointer transition`}
                        >
                          8-bit
                        </button>
                        <button
                          type="button"
                          disabled={!vdd.enabled}
                          onClick={() =>
                            setPrefs((prev) => ({
                              ...prev,
                              virtual_display: {
                                ...prev.virtual_display,
                                bit_depth: 10,
                                hdr_enabled: false,
                              },
                            }))
                          }
                          className={`${
                            vdd.bit_depth !== 8 ? "seg-active" : "seg-idle"
                          } px-4 py-1.5 rounded-[8px] cursor-pointer transition`}
                        >
                          10-bit
                        </button>
                      </div>
                    </div>
                  )}

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !vdd.enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "vddAlways")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "vddAlwaysNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={vdd.always_use_virtual_display}
                      disabled={!vdd.enabled}
                      onChange={(v) =>
                        setPrefs((prev) => ({
                          ...prev,
                          virtual_display: {
                            ...prev.virtual_display,
                            always_use_virtual_display: v,
                          },
                        }))
                      }
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !vdd.enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "blankPhysical")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "blankPhysicalNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={vdd.blank_physical_displays}
                      disabled={!vdd.enabled}
                      onChange={(v) =>
                        setPrefs((prev) => ({
                          ...prev,
                          virtual_display: {
                            ...prev.virtual_display,
                            blank_physical_displays: v,
                          },
                        }))
                      }
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "autoGatherWindows")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "autoGatherWindowsNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={Boolean(vdd.auto_gather_windows)}
                      onChange={(v) =>
                        setPrefs((prev) => ({
                          ...prev,
                          virtual_display: {
                            ...prev.virtual_display,
                            auto_gather_windows: v,
                          },
                        }))
                      }
                    />
                  </div>
                </div>
              </div>

              {/* GROUP 2: HARDWARE & SUNSHINE */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secSunshine")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div className="text-[14px] font-bold truncate" title={gpuDisplay}>
                      {gpuDisplay}
                    </div>
                    <span className="badge-accent text-[12px] mono-num font-bold px-3 py-1 rounded-[6px] shrink-0">
                      {gpuBadge}
                    </span>
                  </div>

                  {gpuList.length > 1 && (
                    <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                      <span className="text-[14px] font-bold">{tr(lang, "gpuSelect")}</span>
                      <div className="select-wrap">
                        <select
                          value={selectedHostGpu}
                          onChange={(e) => {
                            const nextGpu = e.target.value;
                            const nextExpected = nextGpu ? inferEncoderForGpu(nextGpu) : null;
                            setPrefs((prev) => {
                              const curEnc = prev.sunshine.encoder;
                              const resetEnc =
                                Boolean(nextGpu) &&
                                curEnc !== "auto" &&
                                curEnc !== "software" &&
                                nextExpected !== null &&
                                curEnc !== nextExpected;
                              return {
                                ...prev,
                                sunshine: {
                                  ...prev.sunshine,
                                  gpu_adapter: nextGpu,
                                  encoder: resetEnc ? "auto" : curEnc,
                                },
                              };
                            });
                          }}
                          className="field max-w-[320px] truncate"
                        >
                          <option value="">{tr(lang, "autoOpt")}</option>
                          {gpuList.map((gpu) => (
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
                    <span className="text-[14px] font-bold">{tr(lang, "encoder")}</span>
                    <div className="select-wrap">
                      <select
                        value={encoderOptions.includes(sun.encoder) ? sun.encoder : "auto"}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            sunshine: { ...prev.sunshine, encoder: e.target.value },
                          }))
                        }
                        className="field"
                      >
                        {encoderOptions.map((enc) => (
                          <option key={enc} value={enc}>
                            {getEncoderLabel(lang, enc)}
                          </option>
                        ))}
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "encodeMode")}</span>
                    <div className="select-wrap">
                      <select
                        value={sun.encode_profile === "sharp" ? "sharp" : "low_latency"}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            sunshine: {
                              ...prev.sunshine,
                              encode_profile: e.target.value === "sharp" ? "sharp" : "low_latency",
                            },
                          }))
                        }
                        className="field"
                      >
                        <option value="low_latency">{tr(lang, "encodeLowLatency")}</option>
                        <option value="sharp">{tr(lang, "encodeSharp")}</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">HEVC</span>
                    <div className="select-wrap">
                      <select
                        value={sun.hevc_mode}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            sunshine: { ...prev.sunshine, hevc_mode: Number(e.target.value) },
                          }))
                        }
                        className="field"
                      >
                        <option value={0}>{tr(lang, "autoOpt")}</option>
                        <option value={2}>SDR</option>
                        <option value={3}>SDR + HDR</option>
                        <option value={1}>{tr(lang, "offOpt")}</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">AV1</span>
                    <div className="select-wrap">
                      <select
                        value={sun.av1_mode}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            sunshine: { ...prev.sunshine, av1_mode: Number(e.target.value) },
                          }))
                        }
                        className="field"
                      >
                        <option value={0}>{tr(lang, "autoOpt")}</option>
                        <option value={2}>8-bit</option>
                        <option value={3}>8-bit + 10-bit</option>
                        <option value={1}>{tr(lang, "offOpt")}</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">FEC</div>
                      <div className="text-[12.5px] note-txt mt-0.5">{tr(lang, "fecNote")}</div>
                    </div>
                    <input
                      type="number"
                      min={0}
                      max={255}
                      value={sun.fec_percentage}
                      onChange={(e) =>
                        setPrefs((prev) => ({
                          ...prev,
                          sunshine: {
                            ...prev.sunshine,
                            fec_percentage: Math.max(0, Math.min(255, Number(e.target.value) || 0)),
                          },
                        }))
                      }
                      className="field w-[184px] h-[40px] px-3.5 rounded-[10px] text-[14px] mono-num"
                    />
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "minFps")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "minFpsNote")}
                      </div>
                    </div>
                    <input
                      type="number"
                      min={0}
                      max={240}
                      value={minFpsStr}
                      onChange={(e) => {
                        const raw = e.target.value;
                        setMinFpsStr(raw);
                        const parsed = raw.trim() === "" ? null : Math.max(0, Math.min(240, Number(raw) || 0));
                        setPrefs((prev) => ({
                          ...prev,
                          sunshine: {
                            ...prev.sunshine,
                            minimum_fps_target: parsed === 0 ? null : parsed,
                          },
                        }));
                      }}
                      className="field w-[184px] h-[40px] px-3.5 rounded-[10px] text-[14px] mono-num"
                    />
                  </div>
                </div>
              </div>

              {/* GROUP 3: INPUT & SYSTEM (Linked Gamepad child disabled when parent OFF) */}
              <div className="space-y-2">
                <div className="text-[12px] font-bold uppercase tracking-wider section-cap px-1">
                  {tr(lang, "secHostSystem")}
                </div>
                <div className="glass-card rounded-[16px] hairline-list overflow-hidden">
                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <div>
                      <div className="text-[14px] font-bold">{tr(lang, "hostGamepad")}</div>
                      <div className="text-[12.5px] note-txt mt-0.5">
                        {tr(lang, "hostGamepadNote")}
                      </div>
                    </div>
                    <ToggleSwitch
                      checked={sun.controller_enabled}
                      onChange={(v) =>
                        setPrefs((prev) => ({
                          ...prev,
                          sunshine: { ...prev.sunshine, controller_enabled: v },
                        }))
                      }
                    />
                  </div>

                  <div
                    className={`px-5 py-3.5 flex items-center justify-between gap-4 transition-opacity ${
                      !sun.controller_enabled ? "linked-disabled" : ""
                    }`}
                  >
                    <span className="text-[14px] font-bold">{tr(lang, "gamepadType")}</span>
                    <div className="select-wrap">
                      <select
                        disabled={!sun.controller_enabled}
                        value={sun.gamepad_type}
                        onChange={(e) =>
                          setPrefs((prev) => ({
                            ...prev,
                            sunshine: { ...prev.sunshine, gamepad_type: e.target.value },
                          }))
                        }
                        className="field"
                      >
                        <option value="auto">{tr(lang, "autoOpt")}</option>
                        <option value="x360">Xbox 360</option>
                        <option value="ds4">DualShock 4</option>
                      </select>
                      <ChevronDown />
                    </div>
                  </div>

                  <div className="px-5 py-3.5 flex items-center justify-between gap-4">
                    <span className="text-[14px] font-bold">{tr(lang, "autoStart")}</span>
                    <ToggleSwitch
                      checked={prefs.auto_start}
                      onChange={(v) => setPrefs((prev) => ({ ...prev, auto_start: v }))}
                    />
                  </div>
                </div>
              </div>

              <div className="flex justify-end gap-2.5 pt-1">
                <button
                  type="button"
                  disabled={savingPrefs}
                  onClick={() => {
                    setMinFpsStr("");
                    void savePrefs(
                      {
                        ...prefs,
                        auto_start: true,
                        virtual_display: DEFAULT_VDD,
                        sunshine: DEFAULT_SUNSHINE,
                      },
                      true,
                    );
                  }}
                  className="util-btn h-[40px] px-5 rounded-[10px] text-[14px] cursor-pointer transition disabled:opacity-50"
                >
                  {tr(lang, "resetDef")}
                </button>
                <button
                  type="button"
                  disabled={savingPrefs}
                  onClick={() => void savePrefs(prefs, true)}
                  className="btn-primary h-[40px] px-6 rounded-[10px] text-[14px] cursor-pointer transition disabled:opacity-50"
                >
                  {tr(lang, "saveApply")}
                </button>
              </div>
            </div>
          )}
        </main>
      </div>
    </div>
  );
}
