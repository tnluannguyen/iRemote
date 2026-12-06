import React, { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  BackIcon,
  CloseIcon,
  GearIcon,
  LogoutIcon,
  MaximizeIcon,
  MinimizeIcon,
  MoonIcon,
  PlusIcon,
  SunIcon,
  UserIcon,
} from "./Icons";
import { ClientSessionInfo, Lang, Theme } from "../types";
import { localizeError, tr } from "../i18n";

interface TopBarProps {
  isHost: boolean;
  appTitle: string;
  appVersion?: string;
  settingsTitle: string;
  settingsOpen: boolean;
  statusBadge?: { text: string; tone: "accent" | "amber" | "rose" | "neutral" };
  tabs?: ClientSessionInfo[];
  draftTabs?: Array<{ id: string; label: string }>;
  activeTabId?: string | null;
  activeDraftId?: string | null;
  onSelectTab?: (tabId: string | null) => void;
  onCloseTab?: (tabId: string) => void;
  onSelectDraft?: (draftId: string) => void;
  onCloseDraft?: (draftId: string) => void;
  onNewTab?: () => void;
  username: string | null;
  hideAccount?: boolean;
  lang: Lang;
  theme: Theme;
  onOpenSettings: () => void;
  onCloseSettings: () => void;
  onToggleTheme: () => void;
  onToggleLang: () => void;
  onLogin: (username: string, password: string, totp: string) => Promise<void>;
  onLogout: () => Promise<void>;
}

export function TopBar({
  isHost,
  appTitle,
  appVersion,
  settingsTitle,
  settingsOpen,
  statusBadge,
  tabs,
  draftTabs,
  activeTabId,
  activeDraftId,
  onSelectTab,
  onCloseTab,
  onSelectDraft,
  onCloseDraft,
  onNewTab,
  username,
  hideAccount,
  lang,
  theme,
  onOpenSettings,
  onCloseSettings,
  onToggleTheme,
  onToggleLang,
  onLogin,
  onLogout,
}: TopBarProps) {
  const displayVersion = appVersion || __APP_VERSION__;
  const inStreamTab = !isHost && Boolean(activeTabId) && !settingsOpen;
  const openTabs = !isHost ? (tabs ?? []) : [];
  const openDrafts = !isHost ? (draftTabs ?? []) : [];
  const [userOpen, setUserOpen] = useState(false);
  const [uInput, setUInput] = useState("");
  const [pInput, setPInput] = useState("");
  const [totpInput, setTotpInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (inStreamTab || hideAccount) setUserOpen(false);
  }, [inStreamTab, hideAccount]);

  useEffect(() => {
    const onDocClick = (e: MouseEvent) => {
      if (e.button !== 0) return;
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setUserOpen(false);
      }
    };
    document.addEventListener("mousedown", onDocClick);
    return () => document.removeEventListener("mousedown", onDocClick);
  }, []);

  async function submitLogin(e: React.FormEvent) {
    e.preventDefault();
    if (busy || !uInput.trim() || !pInput) return;
    setBusy(true);
    setErr(null);
    try {
      await onLogin(uInput.trim(), pInput, totpInput.trim());
      setPInput("");
      setTotpInput("");
      setUserOpen(false);
    } catch (ex) {
      setErr(localizeError(lang, ex));
    } finally {
      setBusy(false);
    }
  }

  const win = getCurrentWindow();

  function handleHeaderMouseDown(e: React.MouseEvent<HTMLElement>) {
    if (e.button !== 0) return;
    const target = e.target as HTMLElement | null;
    if (target?.closest("button, input, select, textarea, a, [data-no-drag]")) {
      return;
    }
    e.preventDefault();
    if (e.detail === 2) {
      void win.toggleMaximize();
    } else {
      void invoke("start_window_drag");
    }
  }

  const windowControls = (
    <div data-no-drag className="flex items-center gap-1 shrink-0">
      <button
        type="button"
        onClick={() => void win.minimize()}
        className="win-btn w-[32px] h-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
        title={tr(lang, "minimizeTip")}
      >
        <MinimizeIcon />
      </button>
      <button
        type="button"
        onClick={() => void win.toggleMaximize()}
        className="win-btn w-[32px] h-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
        title={tr(lang, "maximizeTip")}
      >
        <MaximizeIcon />
      </button>
      <button
        type="button"
        onClick={() => (isHost ? void invoke("hide_to_tray") : void win.close())}
        className="win-btn-close w-[32px] h-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
        title={isHost ? tr(lang, "hideToTrayTip") : tr(lang, "closeTip")}
      >
        <CloseIcon />
      </button>
    </div>
  );

  if (settingsOpen) {
    return (
      <header
        onMouseDown={handleHeaderMouseDown}
        className="h-[54px] px-7 flex items-center justify-between shrink-0 select-none cursor-default"
      >
        <button
          type="button"
          onClick={onCloseSettings}
          className="flex items-center gap-2.5 text-[15px] font-bold hover:opacity-80 transition cursor-pointer"
        >
          <BackIcon />
          <span>{settingsTitle}</span>
        </button>
        {windowControls}
      </header>
    );
  }

  const renderTabPill = (tab: ClientSessionInfo) => {
    const isActive = activeTabId === tab.tab_id;
    const dotClass = tab.route === "iroh_relay_only" ? "dot-relay" : "dot-lan";
    return (
      <div
        key={tab.tab_id}
        data-no-drag
        role="tab"
        aria-selected={isActive}
        onClick={() => onSelectTab?.(tab.tab_id)}
        onAuxClick={(e) => {
          if (e.button === 1) {
            e.preventDefault();
            onCloseTab?.(tab.tab_id);
          }
        }}
        className={`${
          isActive ? "tab-pill-active" : "tab-pill"
        } h-[32px] pl-3 pr-1.5 rounded-[10px] flex items-center gap-2 text-[12.5px] font-semibold cursor-pointer transition shrink-0 max-w-[190px]`}
        title={tab.host_name}
      >
        <span className={`w-2 h-2 rounded-full shrink-0 ${dotClass}`} />
        <span className="truncate">{tab.host_name}</span>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onCloseTab?.(tab.tab_id);
          }}
          className="w-[20px] h-[20px] rounded-[6px] flex items-center justify-center opacity-70 hover:opacity-100 hover:bg-rose-500/20 hover:text-rose-400 cursor-pointer transition shrink-0"
          title={tr(lang, "disconnectBtn")}
        >
          <CloseIcon />
        </button>
      </div>
    );
  };

  const renderDraftPill = (draft: { id: string; label: string }) => {
    const isActive = !activeTabId && activeDraftId === draft.id;
    return (
      <div
        key={draft.id}
        data-no-drag
        role="tab"
        aria-selected={isActive}
        onClick={() => onSelectDraft?.(draft.id)}
        onAuxClick={(e) => {
          if (e.button === 1) {
            e.preventDefault();
            onCloseDraft?.(draft.id);
          }
        }}
        className={`${
          isActive ? "tab-pill-active" : "tab-pill"
        } h-[32px] pl-3 pr-1.5 rounded-[10px] flex items-center gap-2 text-[12.5px] font-semibold cursor-pointer transition shrink-0 max-w-[160px]`}
        title={draft.label}
      >
        <span className="truncate">{draft.label}</span>
        <button
          type="button"
          onClick={(e) => {
            e.stopPropagation();
            onCloseDraft?.(draft.id);
          }}
          className="w-[20px] h-[20px] rounded-[6px] flex items-center justify-center opacity-70 hover:opacity-100 hover:bg-rose-500/20 hover:text-rose-400 cursor-pointer transition shrink-0"
          title={tr(lang, "closeTip")}
        >
          <CloseIcon />
        </button>
      </div>
    );
  };

  if (inStreamTab) {
    return (
      <header
        onMouseDown={handleHeaderMouseDown}
        className="h-[54px] px-5 flex items-center justify-between gap-2.5 shrink-0 relative z-30 select-none cursor-default"
      >
        <div className="flex items-center gap-2 min-w-0 flex-1">
          <span className="text-[15px] font-bold tracking-tight shrink-0 mr-1">
            {appTitle}
          </span>
          <div className="flex items-center gap-1.5 min-w-0 overflow-x-auto">
            {openTabs.map(renderTabPill)}
            {openDrafts.map(renderDraftPill)}
            <button
              type="button"
              data-no-drag
              onClick={() => onNewTab?.()}
              className="tab-pill h-[32px] w-[32px] rounded-[10px] flex items-center justify-center cursor-pointer transition shrink-0"
              title={tr(lang, "newTabTip")}
            >
              <PlusIcon />
            </button>
          </div>
        </div>
        {windowControls}
      </header>
    );
  }

  return (
    <header
      onMouseDown={handleHeaderMouseDown}
      className="h-[54px] px-7 flex items-center justify-between gap-3 shrink-0 relative z-30 select-none cursor-default"
    >
      {/* Left: Brand + version (+ open background tabs & browser-style draft tabs on iRemote) */}
      <div className="flex items-center gap-2.5 min-w-0">
        <div className="flex items-baseline gap-2 shrink-0">
          <span className="text-[15px] font-bold tracking-tight shrink-0">
            {appTitle}
          </span>
          <span className="text-[12px] font-semibold mono-num version-accent shrink-0">
            {displayVersion}
          </span>
        </div>
        {statusBadge && (
          <span
            className={`${
              statusBadge.tone === "accent"
                ? "badge-accent"
                : statusBadge.tone === "amber"
                  ? "badge-amber"
                  : statusBadge.tone === "rose"
                    ? "bg-rose-500/15 text-rose-500 border border-rose-500/25"
                    : "badge-neutral"
            } text-[11.5px] font-bold px-2.5 py-0.5 rounded-full flex items-center gap-1.5 ml-1 shrink-0`}
          >
            <span
              className={`w-1.5 h-1.5 rounded-full ${
                statusBadge.tone === "accent"
                  ? "bg-emerald-400"
                  : statusBadge.tone === "amber"
                    ? "bg-amber-400"
                    : statusBadge.tone === "rose"
                      ? "bg-rose-500"
                      : "bg-slate-400"
              }`}
            />
            <span>{statusBadge.text}</span>
          </span>
        )}
        {!isHost && (openTabs.length > 0 || openDrafts.length > 0) && (
          <div className="flex items-center gap-1.5 ml-1 min-w-0 overflow-x-auto">
            {openTabs.map(renderTabPill)}
            {openDrafts.map(renderDraftPill)}
            <button
              type="button"
              data-no-drag
              onClick={() => onNewTab?.()}
              className="tab-pill h-[32px] w-[32px] rounded-[10px] flex items-center justify-center cursor-pointer transition shrink-0"
              title={tr(lang, "newTabTip")}
            >
              <PlusIcon />
            </button>
          </div>
        )}
      </div>

      {/* Right: Sleek borderless utility buttons + window buttons */}
      <div data-no-drag className="flex items-center gap-1.5 shrink-0">
        {/* User Icon Popover (Hidden when Relay Server is disabled) */}
        {!hideAccount && (
        <div ref={menuRef} className="relative">
          <button
            type="button"
            onClick={() => {
              setErr(null);
              setUserOpen((v) => !v);
            }}
            className={`util-btn h-[30px] w-[30px] rounded-[10px] flex items-center justify-center cursor-pointer transition relative ${
              username ? "text-emerald-400" : ""
            }`}
            title={username ?? tr(lang, "accountLbl")}
          >
            <UserIcon />
            {username && (
              <span className="w-1.5 h-1.5 rounded-full bg-emerald-400 absolute top-1 right-1" />
            )}
          </button>

          {userOpen && (
            <div
              onMouseDown={(e) => e.stopPropagation()}
              onContextMenu={(e) => e.stopPropagation()}
              className="popover-card select-text absolute right-0 top-[38px] w-[250px] rounded-[14px] p-4 z-50"
            >
              {username ? (
                <div>
                  <div className="text-[11px] font-bold uppercase tracking-wider muted">
                    {tr(lang, "accountLbl")}
                  </div>
                  <div className="text-[14.5px] font-bold mt-0.5 truncate">{username}</div>
                  <div className="text-[11px] font-bold version-accent mt-0.5">
                    {tr(lang, "versionLbl")}: {displayVersion}
                  </div>
                  <hr className="hairline-hr" />
                  <button
                    type="button"
                    disabled={busy}
                    onClick={async () => {
                      if (busy) return;
                      setBusy(true);
                      setErr(null);
                      try {
                        await onLogout();
                        setUserOpen(false);
                      } catch (ex) {
                        setErr(localizeError(lang, ex));
                      } finally {
                        setBusy(false);
                      }
                    }}
                    className="w-full text-left text-[13px] font-semibold text-rose-400 hover:text-rose-300 cursor-pointer flex items-center justify-between py-1 disabled:opacity-50"
                  >
                    <span>{tr(lang, "signOut")}</span>
                    <LogoutIcon />
                  </button>
                  {err && (
                    <div className="text-[12px] text-rose-400 font-medium break-words mt-2">
                      {err}
                    </div>
                  )}
                </div>
              ) : (
                <form onSubmit={(e) => void submitLogin(e)} className="space-y-2.5">
                  <div className="text-[13px] font-bold">{tr(lang, "signInTitle")}</div>
                  <input
                    value={uInput}
                    onChange={(e) => setUInput(e.target.value)}
                    placeholder={tr(lang, "usernamePh")}
                    className="field w-full h-[36px] px-3 rounded-[10px] text-[13px]"
                    autoFocus
                  />
                  <input
                    type="password"
                    value={pInput}
                    onChange={(e) => setPInput(e.target.value)}
                    placeholder={tr(lang, "passwordPh")}
                    className="field w-full h-[36px] px-3 rounded-[10px] text-[13px]"
                  />
                  <input
                    value={totpInput}
                    onChange={(e) => setTotpInput(e.target.value)}
                    placeholder={tr(lang, "totpPh")}
                    className="field w-full h-[34px] px-3 rounded-[10px] text-[12.5px] mono-num"
                  />
                  {err && <div className="text-[12px] text-rose-400 font-medium break-words">{err}</div>}
                  <button
                    type="submit"
                    disabled={busy}
                    className="btn-primary w-full h-[36px] rounded-[10px] text-[13px] cursor-pointer transition"
                  >
                    {busy ? tr(lang, "signingIn") : tr(lang, "signInBtn")}
                  </button>
                  <div className="text-[11px] font-bold version-accent text-center pt-0.5">
                    {tr(lang, "versionLbl")}: {displayVersion}
                  </div>
                </form>
              )}
            </div>
          )}
        </div>
        )}

        {/* Settings Gear Icon */}
        <button
          type="button"
          onClick={onOpenSettings}
          className="util-btn h-[30px] w-[30px] rounded-[10px] flex items-center justify-center cursor-pointer transition"
          title={settingsTitle}
        >
          <GearIcon />
        </button>

        {/* Dark / Light Toggle */}
        <button
          type="button"
          onClick={onToggleTheme}
          className="util-btn h-[30px] w-[30px] rounded-[10px] flex items-center justify-center cursor-pointer transition"
          title={tr(lang, "themeToggleTip")}
        >
          {theme === "dark" ? <MoonIcon /> : <SunIcon />}
        </button>

        {/* VI / EN Toggle */}
        <button
          type="button"
          onClick={onToggleLang}
          className="util-btn h-[30px] px-2.5 rounded-[10px] text-[12px] mono-num font-bold cursor-pointer transition"
        >
          {lang.toUpperCase()}
        </button>

        <div className="w-px h-3.5 bg-current opacity-12 mx-1.5" />
        {windowControls}
      </div>
    </header>
  );
}

export function ToggleSwitch({
  checked,
  disabled,
  onChange,
}: {
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
}) {
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={() => !disabled && onChange(!checked)}
      className={`switch-track ${checked ? "on" : "off"}`}
      aria-pressed={checked}
    >
      <div className="switch-thumb" />
    </button>
  );
}
