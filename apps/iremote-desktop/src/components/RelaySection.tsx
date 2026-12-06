import { useEffect, useRef, useState } from "react";
import { CloseIcon, EyeIcon, EyeOffIcon, PlusIcon } from "./Icons";
import { ToggleSwitch } from "./TopBar";
import { tr } from "../i18n";
import { Lang } from "../types";

function normalizeHttpServerUrl(raw: string): string | null {
  const trimmed = raw.trim().replace(/\/+$/, "");
  if (!trimmed) return null;
  try {
    const parsed = new URL(trimmed);
    if ((parsed.protocol !== "http:" && parsed.protocol !== "https:") || !parsed.hostname) {
      return null;
    }
    return trimmed;
  } catch {
    return null;
  }
}

function maskServerUrl(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return "";
  const schemeIdx = trimmed.indexOf("://");
  const scheme = schemeIdx >= 0 ? trimmed.slice(0, schemeIdx + 3) : "";
  const rest = schemeIdx >= 0 ? trimmed.slice(schemeIdx + 3) : trimmed;
  const slashIdx = rest.indexOf("/");
  const host = slashIdx >= 0 ? rest.slice(0, slashIdx) : rest;
  const dotIdx = host.indexOf(".");
  if (dotIdx > 0) {
    return `${scheme}${host.slice(0, dotIdx + 1)}••••`;
  }
  if (host.length > 4) {
    return `${scheme}${host.slice(0, 4)}••••`;
  }
  return `${scheme}••••`;
}

interface RelaySectionProps {
  lang: Lang;
  enabled: boolean;
  serverUrl: string;
  backupServers: string[];
  onToggleEnabled: (next: boolean) => void;
  onSavePrimary: (url: string, nextBackups?: string[]) => void;
  onChangeBackups: (next: string[]) => void;
  onNotify?: (msg: string, err?: boolean) => void;
}

export function RelaySection({
  lang,
  enabled,
  serverUrl,
  backupServers,
  onToggleEnabled,
  onSavePrimary,
  onChangeBackups,
  onNotify,
}: RelaySectionProps) {
  const [urlInput, setUrlInput] = useState(serverUrl);
  const [editingPrimary, setEditingPrimary] = useState(false);
  const [revealPrimary, setRevealPrimary] = useState(false);
  const [backupOpen, setBackupOpen] = useState(false);
  const [backupInput, setBackupInput] = useState("");
  const [revealedBackups, setRevealedBackups] = useState<Record<number, boolean>>({});
  const primaryInputRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    setUrlInput(serverUrl);
    setEditingPrimary(false);
    setRevealPrimary(false);
  }, [serverUrl]);

  useEffect(() => {
    if (!enabled) {
      setBackupOpen(false);
      setRevealPrimary(false);
      setEditingPrimary(false);
      setRevealedBackups({});
    }
  }, [enabled]);

  useEffect(() => {
    if (!backupOpen) {
      setRevealedBackups({});
      return;
    }
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setBackupOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [backupOpen]);

  function handleSavePrimary() {
    const trimmed = urlInput.trim();
    if (!trimmed) {
      onNotify?.(tr(lang, "serverUrlRequired"), true);
      return;
    }
    const normalized = normalizeHttpServerUrl(trimmed);
    if (!normalized) {
      onNotify?.(tr(lang, "invalidServerUrl"), true);
      return;
    }
    primaryInputRef.current?.blur();
    setEditingPrimary(false);
    setRevealPrimary(false);
    const dedupedBackups = backupServers.filter(
      (item) => (normalizeHttpServerUrl(item) ?? item).toLowerCase() !== normalized.toLowerCase(),
    );
    const backupsChanged = dedupedBackups.length !== backupServers.length;
    if (backupsChanged) {
      setRevealedBackups({});
    }
    onSavePrimary(normalized, backupsChanged ? dedupedBackups : undefined);
  }

  function handleAddBackup() {
    const trimmed = backupInput.trim();
    if (!trimmed) {
      onNotify?.(tr(lang, "serverUrlRequired"), true);
      return;
    }
    const normalized = normalizeHttpServerUrl(trimmed);
    if (!normalized) {
      onNotify?.(tr(lang, "invalidServerUrl"), true);
      return;
    }
    const primaryNorm = normalizeHttpServerUrl(serverUrl);
    if (primaryNorm && normalized.toLowerCase() === primaryNorm.toLowerCase()) {
      onNotify?.(tr(lang, "backupDuplicatePrimary"), true);
      return;
    }
    if (backupServers.some((item) => (normalizeHttpServerUrl(item) ?? item).toLowerCase() === normalized.toLowerCase())) {
      setBackupInput("");
      return;
    }
    onChangeBackups([...backupServers, normalized]);
    setBackupInput("");
    setRevealedBackups({});
    onNotify?.(tr(lang, "backupAdded"), false);
  }

  function handleMoveBackup(index: number, delta: number) {
    const target = index + delta;
    if (target < 0 || target >= backupServers.length) return;
    const next = [...backupServers];
    const tmp = next[index];
    next[index] = next[target];
    next[target] = tmp;
    setRevealedBackups({});
    onChangeBackups(next);
  }

  function handleRemoveBackup(index: number) {
    const next = backupServers.filter((_, idx) => idx !== index);
    setRevealedBackups({});
    onChangeBackups(next);
    onNotify?.(tr(lang, "backupRemoved"), false);
  }

  const hasSavedPrimary = Boolean(serverUrl.trim());
  const isMaskedPrimary = hasSavedPrimary && !editingPrimary && !revealPrimary;
  const primaryDisplayValue = isMaskedPrimary ? maskServerUrl(serverUrl) : urlInput;

  return (
    <>
      <section className="glass-card rounded-[16px] p-5 space-y-3.5 shrink-0">
        <div className="flex items-center justify-between gap-4">
          <div className="flex items-center gap-3 min-w-0">
            <h2 className="text-[15px] font-bold tracking-tight shrink-0">Relay Server</h2>
            {!enabled ? (
              <span className="text-[12.5px] font-semibold text-rose-500 truncate">
                {tr(lang, "localOnlyNote")}
              </span>
            ) : !serverUrl.trim() ? (
              <span className="text-[12.5px] font-semibold text-amber-500 truncate">
                {tr(lang, "relayUrlMissingWarn")}
              </span>
            ) : null}
          </div>
          <div className="flex items-center gap-2.5 shrink-0">
            <button
              type="button"
              disabled={!enabled}
              onClick={() => enabled && setBackupOpen(true)}
              className={`btn-relay h-[26px] px-2 rounded-[8px] flex items-center justify-center gap-1 cursor-pointer transition text-[12px] ${
                !enabled ? "linked-disabled" : ""
              }`}
              title={tr(lang, "backupServersTitle")}
            >
              <PlusIcon />
              {backupServers.length > 0 && (
                <span className="mono-num text-[11px] font-bold">{backupServers.length}</span>
              )}
            </button>
            <ToggleSwitch checked={enabled} onChange={onToggleEnabled} />
          </div>
        </div>

        <div
          className={`grid grid-cols-12 gap-3 transition-opacity ${
            !enabled ? "linked-disabled" : ""
          }`}
        >
          <div className="relative col-span-9">
            <input
              ref={primaryInputRef}
              type="text"
              disabled={!enabled}
              value={primaryDisplayValue}
              onFocus={() => {
                if (!editingPrimary) {
                  setEditingPrimary(true);
                  setUrlInput(serverUrl);
                }
              }}
              onBlur={() => {
                if (hasSavedPrimary && urlInput.trim() === serverUrl.trim()) {
                  setEditingPrimary(false);
                }
              }}
              onChange={(e) => {
                setEditingPrimary(true);
                setUrlInput(e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && enabled) {
                  handleSavePrimary();
                }
              }}
              placeholder="https://iremote.domain.com"
              className="field w-full h-[42px] pl-4 pr-10 rounded-[10px] text-[14px] mono-num"
            />
            {hasSavedPrimary && (!editingPrimary || urlInput.trim() === serverUrl.trim()) && (
              <button
                type="button"
                disabled={!enabled}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => {
                  const nextReveal = !revealPrimary;
                  setRevealPrimary(nextReveal);
                  if (nextReveal) {
                    setEditingPrimary(true);
                  } else {
                    primaryInputRef.current?.blur();
                    setEditingPrimary(false);
                  }
                }}
                className="util-btn absolute right-2 top-1/2 -translate-y-1/2 h-[28px] w-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                title={revealPrimary ? tr(lang, "hideUrl") : tr(lang, "showUrl")}
              >
                {revealPrimary ? <EyeOffIcon /> : <EyeIcon />}
              </button>
            )}
          </div>
          <button
            type="button"
            disabled={!enabled}
            onClick={handleSavePrimary}
            className="btn-primary col-span-3 h-[42px] rounded-[10px] text-[14px] cursor-pointer transition"
          >
            {tr(lang, "save")}
          </button>
        </div>
      </section>

      {backupOpen && enabled && (
        <div
          onClick={(e) => {
            if (e.target === e.currentTarget) {
              setBackupOpen(false);
            }
          }}
          className="fixed inset-0 z-40 bg-black/20 backdrop-blur-[2px] flex items-center justify-center p-6"
        >
          <div className="popover-card rounded-[16px] w-[580px] max-w-[92vw] p-5 space-y-4">
            <div className="flex items-center justify-between gap-3">
              <h3 className="text-[15px] font-bold tracking-tight">
                {tr(lang, "backupServersTitle")}
              </h3>
              <button
                type="button"
                onClick={() => setBackupOpen(false)}
                className="util-btn h-[28px] w-[28px] rounded-[8px] flex items-center justify-center cursor-pointer transition"
                title={tr(lang, "closeTip")}
              >
                <CloseIcon />
              </button>
            </div>

            {backupServers.length === 0 ? (
              <div className="popover-row rounded-[11px] px-4 py-5 text-center text-[13px] font-medium muted">
                {tr(lang, "noBackupServers")}
              </div>
            ) : (
              <div className="max-h-[210px] overflow-y-auto space-y-2 pr-0.5">
                {backupServers.map((url, idx) => {
                  const isRevealed = Boolean(revealedBackups[idx]);
                  return (
                  <div
                    key={`${url}-${idx}`}
                    className="popover-row rounded-[11px] px-3.5 py-2.5 flex items-center justify-between gap-3"
                  >
                    <div className="flex items-center gap-3 min-w-0">
                      <span className="badge-amber w-[24px] h-[24px] rounded-[7px] flex items-center justify-center text-[12px] font-bold mono-num shrink-0">
                        {idx + 1}
                      </span>
                      <span
                        className="text-[13.5px] font-semibold mono-num truncate"
                        title={isRevealed ? url : undefined}
                      >
                        {isRevealed ? url : maskServerUrl(url)}
                      </span>
                    </div>
                    <div className="flex items-center gap-1 shrink-0">
                      <button
                        type="button"
                        onClick={() =>
                          setRevealedBackups((prev) => ({ ...prev, [idx]: !prev[idx] }))
                        }
                        className="util-btn h-[26px] w-[26px] rounded-[7px] flex items-center justify-center cursor-pointer transition"
                        title={isRevealed ? tr(lang, "hideUrl") : tr(lang, "showUrl")}
                      >
                        {isRevealed ? <EyeOffIcon /> : <EyeIcon />}
                      </button>
                      <button
                        type="button"
                        disabled={idx === 0}
                        onClick={() => handleMoveBackup(idx, -1)}
                        className="util-btn h-[26px] w-[26px] rounded-[7px] flex items-center justify-center cursor-pointer transition disabled:opacity-35 disabled:cursor-not-allowed"
                        title={tr(lang, "moveUpTip")}
                      >
                        <svg
                          width="12"
                          height="12"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.4"
                          strokeLinecap="round"
                        >
                          <polyline points="18 15 12 9 6 15" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        disabled={idx === backupServers.length - 1}
                        onClick={() => handleMoveBackup(idx, 1)}
                        className="util-btn h-[26px] w-[26px] rounded-[7px] flex items-center justify-center cursor-pointer transition disabled:opacity-35 disabled:cursor-not-allowed"
                        title={tr(lang, "moveDownTip")}
                      >
                        <svg
                          width="12"
                          height="12"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.4"
                          strokeLinecap="round"
                        >
                          <polyline points="6 9 12 15 18 9" />
                        </svg>
                      </button>
                      <button
                        type="button"
                        onClick={() => handleRemoveBackup(idx)}
                        className="util-btn h-[26px] w-[26px] rounded-[7px] flex items-center justify-center cursor-pointer transition hover:text-rose-500"
                        title={tr(lang, "removeTip")}
                      >
                        <CloseIcon />
                      </button>
                    </div>
                  </div>
                  );
                })}
              </div>
            )}

            <div className="grid grid-cols-12 gap-2.5 pt-1">
              <input
                type="text"
                value={backupInput}
                onChange={(e) => setBackupInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    handleAddBackup();
                  }
                }}
                placeholder="https://backup.domain.com"
                className="popover-field col-span-9 h-[38px] px-3.5 rounded-[10px] text-[13px] mono-num"
              />
              <button
                type="button"
                onClick={handleAddBackup}
                className="btn-primary col-span-3 h-[38px] rounded-[10px] text-[13px] cursor-pointer transition"
              >
                {tr(lang, "addBtn")}
              </button>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
