import { useEffect, useState } from "react";
import {
  Brain,
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  KeyRound,
  RotateCcw,
  Save,
  Send,
  ShieldCheck,
  Sparkles,
  Wrench,
} from "lucide-react";
import { api } from "../api";
import type {
  BrainConfigUpdate,
  BrainRunRecord,
  BrainStateResponse,
  RoomLiveView,
} from "../types";

interface Props {
  rooms: RoomLiveView[];
  selectedRoomId: string | null;
  onRefreshState: () => Promise<void>;
}

const QUICK_PROMPTS = [
  "Check why feed EC dropped — did a jug run empty?",
  "Cross-check primary vs backup pH/EC probes right now.",
  "Audit this room's P1/P2/P3 schedule against Athena stage targets.",
  "Check for stuck holds, tank float mismatches, or sump anomalies.",
];

function fmtTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function BoldText({ text }: { text: string }) {
  const parts = text.split(/(\*\*[^*]+\*\*)/g);
  return (
    <>
      {parts.map((part, i) =>
        part.startsWith("**") && part.endsWith("**") && part.length > 4 ? (
          <strong key={i} className="font-semibold text-white">
            {part.slice(2, -2)}
          </strong>
        ) : (
          <span key={i}>{part}</span>
        )
      )}
    </>
  );
}

export function BrainTab({ rooms, selectedRoomId, onRefreshState }: Props) {
  const [brain, setBrain] = useState<BrainStateResponse | null>(null);
  const [ctxRoomId, setCtxRoomId] = useState<string>(selectedRoomId || "");
  const [chatInput, setChatInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [saving, setSaving] = useState(false);
  const [msg, setMsg] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [expandedRun, setExpandedRun] = useState<Record<number, boolean>>({});

  // Editable form state
  const [enabled, setEnabled] = useState(true);
  const [provider, setProvider] = useState<"anthropic" | "openai_compatible">("anthropic");
  const [model, setModel] = useState("claude-sonnet-4-5");
  const [baseUrl, setBaseUrl] = useState("");
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [clearKey, setClearKey] = useState(false);
  const [wakeOnAlerts, setWakeOnAlerts] = useState(true);
  const [wakeDebounce, setWakeDebounce] = useState(15);
  const [playbookMd, setPlaybookMd] = useState("");
  const [siteNotes, setSiteNotes] = useState("");

  async function loadBrain() {
    try {
      const data = await api.getBrain();
      setBrain(data);
      setEnabled(data.config.enabled);
      setProvider(data.config.provider);
      setModel(data.config.model);
      setBaseUrl(data.config.base_url);
      setWakeOnAlerts(data.config.wake_on_alerts);
      setWakeDebounce(data.config.wake_debounce_min);
      setPlaybookMd(data.config.playbook_md);
      setSiteNotes(data.config.site_notes_md);
      if (data.runs.length > 0) {
        setExpandedRun((prev) => ({ [data.runs[0].id]: true, ...prev }));
      }
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Failed to load Brain" });
    }
  }

  useEffect(() => {
    void loadBrain();
  }, []);

  useEffect(() => {
    if (selectedRoomId) setCtxRoomId(selectedRoomId);
  }, [selectedRoomId]);

  const activeRoom = rooms.find((r) => r.config.id === ctxRoomId) || rooms[0];

  async function handleSaveConfig() {
    setSaving(true);
    setMsg(null);
    try {
      const payload: BrainConfigUpdate = {
        enabled,
        provider,
        model: model.trim(),
        base_url: baseUrl.trim(),
        api_key: apiKeyDraft.trim() || undefined,
        clear_api_key: clearKey,
        playbook_md: playbookMd,
        site_notes_md: siteNotes,
        wake_on_alerts: wakeOnAlerts,
        wake_debounce_min: wakeDebounce,
      };
      const res = await api.saveBrainConfig(payload);
      setApiKeyDraft("");
      setClearKey(false);
      setBrain((prev) => (prev ? { ...prev, config: res.config } : prev));
      setMsg({ kind: "ok", text: "Brain settings, notes and playbook saved." });
      await onRefreshState();
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Save failed" });
    } finally {
      setSaving(false);
    }
  }

  async function handleSendChat(promptOverride?: string) {
    const text = (promptOverride ?? chatInput).trim();
    if (!text) return;
    setBusy(true);
    setMsg(null);
    try {
      const rec = await api.brainChat(activeRoom?.config.id || null, text);
      if (!promptOverride) setChatInput("");
      setBrain((prev) =>
        prev ? { ...prev, runs: [rec, ...prev.runs.filter((r) => r.id !== rec.id)] } : prev
      );
      setExpandedRun((prev) => ({ ...prev, [rec.id]: true }));
      await onRefreshState();
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Brain request failed" });
    } finally {
      setBusy(false);
    }
  }

  async function handleDiagnoseNow() {
    if (!activeRoom) return;
    setBusy(true);
    setMsg(null);
    try {
      const rec = await api.wakeBrain(activeRoom.config.id);
      setBrain((prev) =>
        prev ? { ...prev, runs: [rec, ...prev.runs.filter((r) => r.id !== rec.id)] } : prev
      );
      setExpandedRun((prev) => ({ ...prev, [rec.id]: true }));
      await onRefreshState();
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Diagnosis failed" });
    } finally {
      setBusy(false);
    }
  }

  const runs: BrainRunRecord[] = brain?.runs || [];
  const configured = brain?.config.api_key_configured ?? false;

  return (
    <div className="space-y-4">
      {/* Top Brain Deck */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/70 px-4 py-3">
        <div className="flex flex-wrap items-center gap-3">
          <div className="flex h-9 w-9 items-center justify-center rounded-lg border border-cyan-500/30 bg-cyan-500/15 text-cyan-300">
            <Brain className="h-5 w-5" />
          </div>
          <div>
            <div className="flex flex-wrap items-center gap-2">
              <h2 className="text-sm font-semibold text-zinc-100">Frontier Brain & Playbook</h2>
              <span
                className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[11px] font-medium ${
                  configured
                    ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                    : "border-amber-500/40 bg-amber-500/15 text-amber-300"
                }`}
              >
                <KeyRound className="h-3 w-3" />
                {configured ? `API Key Ready (${brain?.config.api_key_hint})` : "API Key Needed"}
              </span>
              {activeRoom && (
                <span className="rounded-full border border-zinc-700 bg-zinc-800 px-2 py-0.5 text-[11px] font-medium uppercase text-zinc-300">
                  {activeRoom.config.autonomy}
                  {activeRoom.effective_shadow ? " · shadow" : ""}
                </span>
              )}
            </div>
            <p className="text-xs text-zinc-400">
              Multi-turn tool-calling agronomist bounded by compiled Rust physics fuses & allowlists.
            </p>
          </div>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          <select
            value={ctxRoomId}
            onChange={(e) => setCtxRoomId(e.target.value)}
            className="rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-200 focus:border-cyan-500 focus:outline-none"
          >
            {rooms.map((r) => (
              <option key={r.config.id} value={r.config.id}>
                Context: {r.config.name}
              </option>
            ))}
          </select>
          <button
            onClick={handleDiagnoseNow}
            disabled={busy || !activeRoom}
            className="inline-flex items-center gap-1.5 rounded-lg bg-cyan-600 px-3 py-1.5 text-xs font-semibold text-white transition hover:bg-cyan-500 disabled:opacity-50"
          >
            <Sparkles className="h-3.5 w-3.5" />
            {busy ? "Thinking…" : "Diagnose Room Now"}
          </button>
        </div>
      </div>

      {msg && (
        <div
          className={`rounded-lg border px-3 py-2 text-xs ${
            msg.kind === "ok"
              ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-300"
              : "border-rose-500/40 bg-rose-500/10 text-rose-300"
          }`}
        >
          {msg.text}
        </div>
      )}

      <div className="grid gap-4 lg:grid-cols-12">
        {/* Left: Chat + Reasoning Ledger */}
        <div className="space-y-4 lg:col-span-7">
          <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
            <div className="mb-2 flex items-center justify-between">
              <span className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
                Ask the Frontier Brain
              </span>
              <span className="text-[11px] text-zinc-500">
                Reads HA Recorder history before advising
              </span>
            </div>
            <div className="flex gap-2">
              <input
                type="text"
                value={chatInput}
                onChange={(e) => setChatInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && !e.shiftKey) {
                    e.preventDefault();
                    void handleSendChat();
                  }
                }}
                placeholder={`Ask about ${activeRoom?.config.name || "your rooms"} (EC history, pH drift, empty jug, steering)…`}
                className="flex-1 rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-2 text-sm text-zinc-100 placeholder:text-zinc-600 focus:border-cyan-500 focus:outline-none"
              />
              <button
                onClick={() => void handleSendChat()}
                disabled={busy || !chatInput.trim()}
                className="inline-flex items-center gap-1.5 rounded-lg bg-zinc-100 px-3.5 py-2 text-xs font-semibold text-zinc-900 transition hover:bg-white disabled:opacity-40"
              >
                <Send className="h-3.5 w-3.5" />
                Send
              </button>
            </div>
            <div className="mt-2.5 flex flex-wrap gap-1.5">
              {QUICK_PROMPTS.map((qp) => (
                <button
                  key={qp}
                  onClick={() => void handleSendChat(qp)}
                  disabled={busy}
                  className="rounded-full border border-zinc-800 bg-zinc-950/70 px-2.5 py-1 text-[11px] text-zinc-400 transition hover:border-zinc-600 hover:text-zinc-200 disabled:opacity-40"
                >
                  {qp}
                </button>
              ))}
            </div>
          </div>

          <div className="space-y-3">
            <div className="flex items-center justify-between px-1">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
                Reasoning & Tool-Call Ledger ({runs.length})
              </h3>
              <span className="inline-flex items-center gap-1 text-[11px] text-zinc-500">
                <ShieldCheck className="h-3.5 w-3.5 text-emerald-400" />
                Executed vs Proposed strictly enforced in Rust
              </span>
            </div>

            {runs.length === 0 ? (
              <div className="rounded-xl border border-dashed border-zinc-800 bg-zinc-900/30 p-8 text-center text-sm text-zinc-500">
                No Brain runs yet. Paste an API key on the right and click{" "}
                <strong className="text-zinc-300">Diagnose Room Now</strong>.
              </div>
            ) : (
              runs.map((run) => {
                const open = !!expandedRun[run.id];
                return (
                  <div
                    key={run.id}
                    className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4"
                  >
                    <div className="mb-2 flex flex-wrap items-center justify-between gap-2">
                      <div className="flex flex-wrap items-center gap-2">
                        <span className="rounded-md border border-cyan-500/30 bg-cyan-500/15 px-2 py-0.5 font-mono text-[11px] text-cyan-300">
                          {run.trigger}
                        </span>
                        {run.room_id && (
                          <span className="rounded-md border border-zinc-700 bg-zinc-800 px-1.5 py-0.5 text-[11px] uppercase text-zinc-300">
                            {run.room_id}
                          </span>
                        )}
                        <span className="rounded-md border border-zinc-700/80 bg-zinc-950 px-1.5 py-0.5 text-[11px] text-zinc-400">
                          {run.autonomy}
                        </span>
                      </div>
                      <span className="text-[11px] text-zinc-500">{fmtTime(run.created_at)}</span>
                    </div>

                    <p className="whitespace-pre-wrap text-sm leading-relaxed text-zinc-200">
                      <BoldText text={run.diagnosis} />
                    </p>

                    {run.tools.length > 0 && (
                      <div className="mt-3 border-t border-zinc-800/80 pt-2.5">
                        <button
                          onClick={() =>
                            setExpandedRun((prev) => ({ ...prev, [run.id]: !open }))
                          }
                          className="inline-flex items-center gap-1.5 text-xs font-medium text-zinc-400 hover:text-zinc-200"
                        >
                          {open ? (
                            <ChevronDown className="h-3.5 w-3.5" />
                          ) : (
                            <ChevronRight className="h-3.5 w-3.5" />
                          )}
                          <Wrench className="h-3.5 w-3.5" />
                          {run.tools.length} tool call{run.tools.length === 1 ? "" : "s"}
                        </button>

                        {open && (
                          <div className="mt-2 space-y-2">
                            {run.tools.map((tc, idx) => (
                              <div
                                key={idx}
                                className="rounded-lg border border-zinc-800 bg-zinc-950/90 p-2.5 text-xs"
                              >
                                <div className="mb-1.5 flex items-center justify-between gap-2">
                                  <span className="font-mono font-semibold text-zinc-200">
                                    {tc.tool}()
                                  </span>
                                  <span
                                    className={`inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-[10px] font-semibold uppercase ${
                                      tc.executed
                                        ? "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                                        : "border-amber-500/40 bg-amber-500/15 text-amber-300"
                                    }`}
                                  >
                                    {tc.executed ? (
                                      <CheckCircle2 className="h-2.5 w-2.5" />
                                    ) : null}
                                    {tc.executed ? "executed" : "proposed / gated"}
                                  </span>
                                </div>
                                <pre className="overflow-x-auto rounded bg-zinc-900/70 p-2 font-mono text-[10px] text-zinc-400">
                                  {JSON.stringify({ input: tc.input, output: tc.output }, null, 2)}
                                </pre>
                              </div>
                            ))}
                          </div>
                        )}
                      </div>
                    )}
                  </div>
                );
              })
            )}
          </div>
        </div>

        {/* Right: Provider Settings & Editable Grower Playbook */}
        <div className="space-y-4 lg:col-span-5">
          <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
            <div className="flex items-center justify-between">
              <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
                AI Model & Wake Policy
              </h3>
              <label className="inline-flex cursor-pointer items-center gap-2 text-xs text-zinc-300">
                <input
                  type="checkbox"
                  checked={enabled}
                  onChange={(e) => setEnabled(e.target.checked)}
                  className="accent-cyan-500"
                />
                Enabled
              </label>
            </div>

            <div className="grid grid-cols-2 gap-2.5">
              <label className="space-y-1 text-xs">
                <span className="text-zinc-400">Provider</span>
                <select
                  value={provider}
                  onChange={(e) => {
                    const next = e.target.value as "anthropic" | "openai_compatible";
                    setProvider(next);
                    if (next === "openai_compatible" && model.startsWith("claude")) {
                      setModel("gpt-4.1");
                    } else if (next === "anthropic" && !model.startsWith("claude")) {
                      setModel("claude-sonnet-4-5");
                    }
                  }}
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-xs text-zinc-100"
                >
                  <option value="anthropic">Anthropic Claude</option>
                  <option value="openai_compatible">OpenAI-Compatible</option>
                </select>
              </label>

              <label className="space-y-1 text-xs">
                <span className="text-zinc-400">Model</span>
                <input
                  type="text"
                  value={model}
                  onChange={(e) => setModel(e.target.value)}
                  className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-xs text-zinc-100"
                />
              </label>
            </div>

            <label className="block space-y-1 text-xs">
              <span className="text-zinc-400">
                Base URL <span className="text-zinc-600">(optional — Gemini, OpenRouter, Ollama)</span>
              </span>
              <input
                type="text"
                value={baseUrl}
                onChange={(e) => setBaseUrl(e.target.value)}
                placeholder={
                  provider === "anthropic"
                    ? "https://api.anthropic.com/v1"
                    : "https://api.openai.com/v1"
                }
                className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-600"
              />
            </label>

            <label className="block space-y-1 text-xs">
              <span className="text-zinc-400">
                API Key{" "}
                {configured && (
                  <span className="text-emerald-400">
                    (saved: {brain?.config.api_key_hint})
                  </span>
                )}
              </span>
              <input
                type="password"
                value={apiKeyDraft}
                onChange={(e) => setApiKeyDraft(e.target.value)}
                placeholder={
                  configured ? "Leave blank to keep existing key" : "sk-ant-… or sk-…"
                }
                className="w-full rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono text-xs text-zinc-100 placeholder:text-zinc-600"
              />
            </label>

            {configured && (
              <label className="inline-flex cursor-pointer items-center gap-2 text-[11px] text-zinc-400">
                <input
                  type="checkbox"
                  checked={clearKey}
                  onChange={(e) => setClearKey(e.target.checked)}
                  className="accent-rose-500"
                />
                Clear saved API key on save
              </label>
            )}

            <div className="flex items-center justify-between gap-2 border-t border-zinc-800/80 pt-2.5 text-xs">
              <label className="inline-flex cursor-pointer items-center gap-2 text-zinc-300">
                <input
                  type="checkbox"
                  checked={wakeOnAlerts}
                  onChange={(e) => setWakeOnAlerts(e.target.checked)}
                  className="accent-cyan-500"
                />
                Auto-wake on alerts
              </label>
              <label className="inline-flex items-center gap-1.5 text-zinc-400">
                Debounce
                <input
                  type="number"
                  min={1}
                  max={240}
                  value={wakeDebounce}
                  onChange={(e) => setWakeDebounce(Number(e.target.value) || 15)}
                  className="w-14 rounded border border-zinc-700 bg-zinc-950 px-1.5 py-1 text-center font-mono text-xs text-zinc-100"
                />
                min
              </label>
            </div>
          </div>

          <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-2.5">
            <div>
              <label
                htmlFor="site-notes"
                className="text-xs font-semibold uppercase tracking-wide text-zinc-300"
              >
                Site notes
              </label>
              <p className="text-[11px] text-zinc-500">
                What is true only here: odd probes, tank quirks, crop week. Updates never change
                these.
              </p>
            </div>
            <textarea
              id="site-notes"
              value={siteNotes}
              onChange={(e) => setSiteNotes(e.target.value)}
              rows={6}
              className="w-full rounded-lg border border-zinc-700 bg-zinc-950 p-3 font-mono text-[11px] leading-relaxed text-zinc-200 focus:border-cyan-500 focus:outline-none"
            />

            <div className="flex flex-wrap items-center justify-between gap-2">
              <div>
                <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-300">
                  Grower Playbook
                </h3>
                <p className="text-[11px] text-zinc-500">
                  How the Brain thinks. Leave it unedited and it improves with each update.
                </p>
              </div>
              <button
                onClick={() => {
                  if (brain?.default_playbook_md) {
                    setPlaybookMd(brain.default_playbook_md);
                    setMsg({
                      kind: "ok",
                      text: "Default playbook loaded. Save to keep it.",
                    });
                  }
                }}
                className="inline-flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-950 px-2 py-1 text-[11px] text-zinc-300 hover:border-zinc-500"
              >
                <RotateCcw className="h-3 w-3" />
                Reset Default
              </button>
            </div>

            <textarea
              value={playbookMd}
              onChange={(e) => setPlaybookMd(e.target.value)}
              rows={18}
              className="w-full rounded-lg border border-zinc-700 bg-zinc-950 p-3 font-mono text-[11px] leading-relaxed text-zinc-200 focus:border-cyan-500 focus:outline-none"
            />

            <button
              data-agent-confirm="Save Frontier Brain API configuration and Grower Playbook"
              onClick={handleSaveConfig}
              disabled={saving}
              className="inline-flex w-full items-center justify-center gap-1.5 rounded-lg bg-emerald-600 px-3 py-2 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
            >
              <Save className="h-3.5 w-3.5" />
              {saving ? "Saving…" : "Save Brain Config & Playbook"}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
