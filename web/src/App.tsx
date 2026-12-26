import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  Brain,
  CheckCircle2,
  Droplets,
  FlaskConical,
  OctagonAlert,
  Play,
  Plus,
  Power,
  ShieldAlert,
  Sliders,
  Sparkles,
  Sprout,
  Square,
  Wand2,
} from "lucide-react";
import { api, wsStreamUrl } from "./api";
import { BoldText, BrainTab } from "./components/BrainTab";
import { SetupTab } from "./components/SetupTab";
import {
  STAGE_PRESETS,
  type AutonomyMode,
  type EntityPickerItem,
  type PumpRole,
  type RoomConfig,
  type RoomLiveView,
  type SystemSnapshot,
} from "./types";

type Tab = "live" | "brain" | "chemistry" | "setup";

const ROLE_LABELS: Record<PumpRole, { badge: string; color: string }> = {
  balance_ph_up: {
    badge: "pH UP · SILICATE",
    color: "border-cyan-500/40 bg-cyan-500/15 text-cyan-300",
  },
  ph_down: {
    badge: "pH DOWN · ACID",
    color: "border-rose-500/40 bg-rose-500/15 text-rose-300",
  },
  core: {
    badge: "BASE · CALCIUM",
    color: "border-amber-500/40 bg-amber-500/15 text-amber-300",
  },
  bloom: {
    badge: "FLOWER MACRO",
    color: "border-pink-500/40 bg-pink-500/15 text-pink-300",
  },
  grow: {
    badge: "VEG MACRO",
    color: "border-emerald-500/40 bg-emerald-500/15 text-emerald-300",
  },
  fade: {
    badge: "FINISH · 0-N",
    color: "border-purple-500/40 bg-purple-500/15 text-purple-300",
  },
  cleanse: {
    badge: "HYPOCHLOROUS",
    color: "border-sky-500/40 bg-sky-500/15 text-sky-300",
  },
};

function blankRoomTemplate(): RoomConfig {
  return {
    id: "room_1",
    name: "Flower Room",
    enabled: false,
    shadow: true,
    autonomy: "observe",
    lights_on: "22:00",
    lights_off: "10:00",
    media_litres: 8.3,
    flow_lph_per_plant: 2.4,
    strategy: { ...STAGE_PRESETS.bulk.strategy },
    hardware: {
      pump: "",
      mainline: "",
      max_shot_sec: 900,
      pump_power_sensor: "",
      backup_pump: "",
      sensor_node_restarts: [],
      zones: [
        { id: 1, name: "Row 1", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
        { id: 2, name: "Row 2", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
        { id: 3, name: "Row 3", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
      ],
    },
    hard_stops: { low_float: null, leak_sensors: [], hold_switches: [] },
    alerts: {
      feed_ec: null,
      backup_feed_ec: null,
      feed_ph: null,
      backup_feed_ph: null,
      tank_level_sensor: "",
      sump_power: null,
      notify_service: "",
    },
    chemistry: {
      tank_size_l: 200,
      mix_pump: "",
      mix_valve: "",
      mix_power_sensor: "",
      mix_min_watts: 80,
      mix_minutes: 4,
      target_ph_min: 5.8,
      target_ph_max: 6.2,
      max_ph_dose_ml: 35,
      max_macro_dose_ml: 500,
      target_ec_min: 2.4,
      target_ec_max: 3.2,
      refill_action: "",
      fill_valve: "",
      full_sensor: "",
      full_state: "on",
      pumps: [],
    },
  };
}

function fmtPhase(phase?: string): { label: string; cls: string } {
  switch (phase) {
    case "p1_ramp":
      return {
        label: "P1 RAMP",
        cls: "border-blue-500/40 bg-blue-500/15 text-blue-300",
      };
    case "p2_maintain":
      return {
        label: "P2 MAINTAIN",
        cls: "border-emerald-500/40 bg-emerald-500/15 text-emerald-300",
      };
    default:
      return {
        label: "P3 DRYBACK",
        cls: "border-amber-500/40 bg-amber-500/15 text-amber-300",
      };
  }
}

function fmtShortTime(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return iso;
  return d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export function App() {
  const [snap, setSnap] = useState<SystemSnapshot | null>(null);
  const [tab, setTab] = useState<Tab>("live");
  const [selectedRoomId, setSelectedRoomId] = useState<string | null>(null);
  const [entities, setEntities] = useState<EntityPickerItem[]>([]);
  const [notifyServices, setNotifyServices] = useState<string[]>([]);
  const [toast, setToast] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [doseBusy, setDoseBusy] = useState<string | null>(null);
  const [addingNew, setAddingNew] = useState(false);

  async function refresh() {
    const data = await api.getState();
    setSnap(data);
    setSelectedRoomId((cur) => {
      if (cur && data.rooms.some((r) => r.config.id === cur)) return cur;
      return data.rooms[0]?.config.id ?? null;
    });
  }

  useEffect(() => {
    void refresh();
    void api
      .getHaEntities()
      .then((res) => {
        setEntities(res.entities);
        setNotifyServices(res.notify_services);
      })
      .catch(() => {});

    let ws: WebSocket | null = null;
    let alive = true;
    function connect() {
      if (!alive) return;
      ws = new WebSocket(wsStreamUrl());
      ws.onmessage = (ev) => {
        try {
          const parsed = JSON.parse(ev.data) as SystemSnapshot;
          setSnap(parsed);
          setSelectedRoomId((cur) => {
            if (cur && parsed.rooms.some((r) => r.config.id === cur)) return cur;
            return parsed.rooms[0]?.config.id ?? null;
          });
        } catch {
          // ignore malformed frame
        }
      };
      ws.onclose = () => {
        if (alive) setTimeout(connect, 3000);
      };
    }
    connect();
    return () => {
      alive = false;
      ws?.close();
    };
  }, []);

  const room: RoomLiveView | undefined = useMemo(() => {
    if (!snap || snap.rooms.length === 0) return undefined;
    return snap.rooms.find((r) => r.config.id === selectedRoomId) || snap.rooms[0];
  }, [snap, selectedRoomId]);

  function flash(kind: "ok" | "err", text: string) {
    setToast({ kind, text });
    setTimeout(() => setToast((t) => (t?.text === text ? null : t)), 4500);
  }

  async function handleToggle(enabled: boolean) {
    if (!room) return;
    try {
      await api.toggleRoom(room.config.id, enabled);
      await refresh();
      flash("ok", `${room.config.name} Master Switch turned ${enabled ? "ON" : "OFF"}.`);
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Toggle failed");
    }
  }

  async function handleAutonomy(mode: AutonomyMode) {
    if (!room) return;
    try {
      await api.setAutonomy(room.config.id, mode);
      await refresh();
      flash("ok", `Brain autonomy set to ${mode.toUpperCase()} on ${room.config.name}.`);
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Autonomy update failed");
    }
  }

  async function handleShot(zoneId: number, duration?: number) {
    if (!room) return;
    try {
      const res = await api.fireManualShot(room.config.id, zoneId, duration);
      flash(
        "ok",
        `Started ${res.duration_s.toFixed(0)}s ${room.effective_shadow ? "(shadow) " : ""}shot on Zone ${zoneId}.`
      );
      await refresh();
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Shot failed");
    }
  }

  async function handleStop() {
    if (!room) return;
    try {
      await api.stopRoom(room.config.id);
      flash("ok", `Stop signal sent to ${room.config.name}.`);
      await refresh();
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Stop failed");
    }
  }

  async function handleClearFault() {
    if (!room) return;
    try {
      await api.clearFault(room.config.id);
      flash("ok", `Cleared latched faults on ${room.config.name}.`);
      await refresh();
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Clear fault failed");
    }
  }

  async function handleDose(pumpId: string, ml: number) {
    if (!room) return;
    setDoseBusy(`${pumpId}:${ml}`);
    try {
      const res = await api.manualDose(room.config.id, pumpId, ml, true);
      flash("ok", res.report.summary);
      await refresh();
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Dose failed");
    } finally {
      setDoseBusy(null);
    }
  }

  async function handleQuickAutoImport() {
    try {
      const res = await api.autoImportHa();
      await refresh();
      if (res.imported.length > 0) {
        setSelectedRoomId(res.imported[0]);
        flash("ok", `Imported ${res.imported.join(", ").toUpperCase()} in Shadow + Observe mode.`);
      } else {
        flash("err", "No known F1/F2 entities found in HA states.");
      }
    } catch (e) {
      flash("err", e instanceof Error ? e.message : "Auto-import failed");
    }
  }

  const tabs: { id: Tab; label: string; icon: typeof Activity }[] = [
    { id: "live", label: "Live Room", icon: Activity },
    { id: "brain", label: "Frontier Brain & Playbook", icon: Brain },
    { id: "chemistry", label: "Tank & Dosing Rack", icon: FlaskConical },
    { id: "setup", label: "Athena Curve & Setup", icon: Sliders },
  ];

  return (
    <div className="min-h-screen bg-zinc-950 text-zinc-100">
      {/* Header */}
      <header className="sticky top-0 z-30 border-b border-zinc-800/80 bg-zinc-950/90 backdrop-blur">
        <div className="mx-auto flex max-w-7xl flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl border border-emerald-500/30 bg-emerald-500/15 text-emerald-400">
              <Sprout className="h-5 w-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <h1 className="text-base font-bold tracking-tight text-white">Xylem</h1>
                <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                  v{snap?.version || "0.2.0"}
                </span>
                {snap?.global_shadow && (
                  <span className="rounded-full border border-amber-500/40 bg-amber-500/15 px-2 py-0.5 text-[10px] font-semibold uppercase text-amber-300">
                    Global Shadow
                  </span>
                )}
              </div>
              <p className="text-[11px] text-zinc-400">
                Spinal Cord + Frontier Brain · {snap?.ha_mode || "connecting…"} · 0 HA helpers
              </p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-2">
            {snap?.rooms.map((r) => (
              <button
                key={r.config.id}
                onClick={() => {
                  setSelectedRoomId(r.config.id);
                  setAddingNew(false);
                }}
                className={`rounded-lg border px-2.5 py-1 text-xs font-medium transition ${
                  room?.config.id === r.config.id && !addingNew
                    ? "border-emerald-500/50 bg-emerald-500/15 text-emerald-200"
                    : "border-zinc-800 bg-zinc-900 text-zinc-400 hover:text-zinc-200"
                }`}
              >
                {r.config.name}
              </button>
            ))}
            <button
              onClick={() => {
                setAddingNew(true);
                setTab("setup");
              }}
              className="inline-flex items-center gap-1 rounded-lg border border-zinc-800 bg-zinc-900 px-2.5 py-1 text-xs text-zinc-300 hover:border-zinc-600"
            >
              <Plus className="h-3.5 w-3.5" /> Add Room
            </button>
          </div>
        </div>

        {/* Navigation Tabs */}
        <nav className="mx-auto flex max-w-7xl gap-1 overflow-x-auto px-4">
          {tabs.map((t) => {
            const Icon = t.icon;
            const active = tab === t.id;
            return (
              <button
                key={t.id}
                onClick={() => setTab(t.id)}
                className={`inline-flex shrink-0 items-center gap-1.5 border-b-2 px-3 py-2 text-xs font-medium transition ${
                  active
                    ? "border-emerald-400 text-white"
                    : "border-transparent text-zinc-400 hover:text-zinc-200"
                }`}
              >
                <Icon className="h-3.5 w-3.5" />
                {t.label}
              </button>
            );
          })}
        </nav>
      </header>

      <main className="mx-auto max-w-7xl px-4 py-5">
        {toast && (
          <div
            className={`mb-4 rounded-xl border px-3.5 py-2.5 text-xs ${
              toast.kind === "ok"
                ? "border-emerald-500/40 bg-emerald-500/10 text-emerald-200"
                : "border-rose-500/40 bg-rose-500/10 text-rose-200"
            }`}
          >
            {toast.text}
          </div>
        )}

        {/* Empty State (before HA auto-import) */}
        {(!room || snap?.rooms.length === 0) && tab !== "brain" && !addingNew ? (
          <div className="mx-auto max-w-lg rounded-2xl border border-zinc-800 bg-zinc-900/60 p-8 text-center">
            <Sprout className="mx-auto mb-3 h-10 w-10 text-emerald-400" />
            <h2 className="text-lg font-semibold text-white">No Rooms Configured Yet</h2>
            <p className="mt-1 text-sm text-zinc-400">
              Auto-import Flower 1 &amp; Flower 2 from Home Assistant in safe{" "}
              <strong className="text-zinc-200">Shadow + Observe</strong> mode, or add a room manually.
            </p>
            <div className="mt-5 flex flex-wrap justify-center gap-2.5">
              <button
                data-agent-confirm="Auto-import F1 & F2 rooms from Home Assistant in Shadow + Observe mode"
                onClick={handleQuickAutoImport}
                className="inline-flex items-center gap-1.5 rounded-lg bg-cyan-600 px-4 py-2 text-xs font-semibold text-white hover:bg-cyan-500"
              >
                <Wand2 className="h-4 w-4" />
                Auto-Import F1 &amp; F2 from HA
              </button>
              <button
                onClick={() => {
                  setAddingNew(true);
                  setTab("setup");
                }}
                className="inline-flex items-center gap-1.5 rounded-lg border border-zinc-700 bg-zinc-950 px-4 py-2 text-xs font-semibold text-zinc-200 hover:border-zinc-500"
              >
                <Plus className="h-4 w-4" />
                Manual Setup
              </button>
            </div>
          </div>
        ) : null}

        {/* TAB 1: LIVE ROOM */}
        {tab === "live" && room && (
          <div className="space-y-4">
            {/* Command Bar */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/70 px-4 py-3">
              <div className="flex flex-wrap items-center gap-3">
                <button
                  data-agent-confirm={`Turn ${room.config.enabled ? "OFF" : "ON"} Master Switch for ${room.config.name}`}
                  onClick={() => handleToggle(!room.config.enabled)}
                  className={`inline-flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition ${
                    room.config.enabled
                      ? "bg-emerald-600 text-white hover:bg-emerald-500"
                      : "border border-zinc-700 bg-zinc-800 text-zinc-300 hover:bg-zinc-700"
                  }`}
                >
                  <Power className="h-3.5 w-3.5" />
                  Master {room.config.enabled ? "ON" : "OFF"}
                </button>

                {/* Autonomy Mode Pill */}
                <div className="inline-flex items-center rounded-lg border border-zinc-800 bg-zinc-950 p-0.5 text-[11px]">
                  {(["observe", "assisted", "autopilot"] as AutonomyMode[]).map((m) => {
                    const active = room.config.autonomy === m;
                    return (
                      <button
                        key={m}
                        data-agent-confirm={
                          m === "autopilot"
                            ? `Enable Autopilot tool authority for the Frontier Brain on ${room.config.name}`
                            : undefined
                        }
                        onClick={() => handleAutonomy(m)}
                        className={`rounded-md px-2.5 py-1 font-semibold capitalize transition ${
                          active
                            ? m === "autopilot"
                              ? "bg-amber-500/20 text-amber-300"
                              : m === "assisted"
                                ? "bg-cyan-500/20 text-cyan-300"
                                : "bg-zinc-800 text-white"
                            : "text-zinc-500 hover:text-zinc-300"
                        }`}
                      >
                        {m}
                      </button>
                    );
                  })}
                </div>

                {room.effective_shadow && (
                  <span className="rounded-full border border-amber-500/30 bg-amber-500/10 px-2 py-0.5 text-[11px] text-amber-300">
                    Dry-run (Shadow)
                  </span>
                )}
              </div>

              <div className="flex flex-wrap items-center gap-2">
                <button
                  onClick={() => setTab("brain")}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-cyan-500/40 bg-cyan-500/15 px-3 py-1.5 text-xs font-semibold text-cyan-200 hover:bg-cyan-500/25"
                >
                  <Sparkles className="h-3.5 w-3.5" />
                  Ask Brain
                </button>
                <button
                  data-agent-confirm={`Stop all active irrigation shots in ${room.config.name}`}
                  onClick={handleStop}
                  className="inline-flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/15 px-3 py-1.5 text-xs font-semibold text-rose-200 hover:bg-rose-500/25"
                >
                  <Square className="h-3.5 w-3.5" />
                  Stop Now
                </button>
              </div>
            </div>

            {/* Hard Stop Banner */}
            {room.hard_stop && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-rose-500/50 bg-rose-500/10 px-4 py-3 text-sm text-rose-200">
                <div className="flex items-center gap-2.5">
                  <OctagonAlert className="h-5 w-5 shrink-0 text-rose-400" />
                  <span>
                    <strong>Hard Stop:</strong>{" "}
                    {room.hard_stop.kind === "master_off"
                      ? "Room Master Switch is OFF"
                      : room.hard_stop.kind === "manual_hold"
                        ? `Paused by hold switch (${room.hard_stop.entity})`
                        : room.hard_stop.reason}
                  </span>
                </div>
                {room.hard_stop.kind === "hardware_fault" && room.hard_stop.latched && (
                  <button
                    data-agent-confirm={`Clear latched hardware fault on ${room.config.name}`}
                    onClick={handleClearFault}
                    className="rounded-lg bg-rose-600 px-3 py-1 text-xs font-semibold text-white hover:bg-rose-500"
                  >
                    Clear Fault
                  </button>
                )}
              </div>
            )}

            {/* Non-blocking Alerts */}
            {room.alerts.length > 0 && (
              <div className="flex flex-wrap gap-2">
                {room.alerts.map((al) => (
                  <div
                    key={al.key}
                    className="inline-flex items-center gap-1.5 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-xs text-amber-200"
                  >
                    <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-amber-400" />
                    <span>
                      <strong>{al.code}:</strong> {al.message}
                    </span>
                  </div>
                ))}
              </div>
            )}

            {/* Active Shot / Recirc Job */}
            {(room.active_shot || room.active_chemistry) && (
              <div className="rounded-xl border border-emerald-500/40 bg-emerald-500/10 px-4 py-3 text-xs text-emerald-100">
                {room.active_shot && (
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-semibold">
                      Watering {room.active_shot.zone_name} · {room.active_shot.reason}
                    </span>
                    <span className="font-mono tabular-nums">
                      {room.active_shot.elapsed_s.toFixed(0)}s / {room.active_shot.target_s.toFixed(0)}s ·{" "}
                      {Math.round(room.active_shot.target_ml)} mL
                    </span>
                  </div>
                )}
                {room.active_chemistry && (
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <span className="font-semibold">
                      {room.active_chemistry.summary} · {room.active_chemistry.step}
                    </span>
                    <span className="font-mono tabular-nums">
                      {room.active_chemistry.elapsed_s.toFixed(0)}s /{" "}
                      {room.active_chemistry.total_est_s.toFixed(0)}s
                    </span>
                  </div>
                )}
              </div>
            )}

            {/* Zone Cards */}
            <div className="grid gap-4 md:grid-cols-3">
              {room.zones.map((z) => {
                const ph = fmtPhase(z.eval?.phase);
                return (
                  <div
                    key={z.id}
                    className="flex flex-col justify-between rounded-xl border border-zinc-800 bg-zinc-900/60 p-4"
                  >
                    <div>
                      <div className="flex items-center justify-between gap-2">
                        <h3 className="text-sm font-semibold text-white">{z.name}</h3>
                        <span
                          className={`rounded-full border px-2 py-0.5 font-mono text-[10px] font-semibold ${ph.cls}`}
                        >
                          {ph.label}
                        </span>
                      </div>

                      <div className="mt-3 flex items-baseline justify-between">
                        <div>
                          <div className="text-[10px] uppercase tracking-wider text-zinc-500">
                            VWC
                          </div>
                          <div className="font-mono text-3xl font-bold tabular-nums text-white">
                            {z.vwc != null ? `${z.vwc.toFixed(1)}%` : "—"}
                          </div>
                        </div>
                        <div className="text-right">
                          <div className="text-[10px] uppercase tracking-wider text-zinc-500">
                            Pore EC
                          </div>
                          <div className="font-mono text-xl font-semibold tabular-nums text-emerald-300">
                            {z.ec != null ? z.ec.toFixed(2) : "—"}
                          </div>
                        </div>
                      </div>

                      <p className="mt-2.5 text-xs text-zinc-400">
                        {z.eval?.status_line || "Waiting for tick…"}
                      </p>

                      {z.isolated_fault && (
                        <div className="mt-2 flex items-center gap-1.5 rounded border border-rose-500/30 bg-rose-500/10 px-2 py-1 text-[11px] text-rose-300">
                          <ShieldAlert className="h-3.5 w-3.5 shrink-0" />
                          {z.isolated_fault}
                        </div>
                      )}

                      <div className="mt-3 grid grid-cols-3 gap-2 rounded-lg border border-zinc-800/80 bg-zinc-950/60 p-2 text-center font-mono text-[11px]">
                        <div>
                          <div className="text-[9px] text-zinc-500">P1</div>
                          <div className="text-zinc-200">{z.runtime.p1_shots_today}</div>
                        </div>
                        <div>
                          <div className="text-[9px] text-zinc-500">P2</div>
                          <div className="text-zinc-200">{z.runtime.p2_shots_today}</div>
                        </div>
                        <div>
                          <div className="text-[9px] text-zinc-500">TODAY</div>
                          <div className="text-zinc-200">
                            {(z.runtime.delivered_ml_today / 1000).toFixed(2)} L
                          </div>
                        </div>
                      </div>
                    </div>

                    <div className="mt-3 flex gap-2">
                      <button
                        data-agent-confirm={`Run 5s valve test on ${room.config.name} ${z.name}`}
                        onClick={() => handleShot(z.id, 5)}
                        className="flex-1 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 text-xs font-medium text-zinc-200 transition hover:border-zinc-500"
                      >
                        5s Test
                      </button>
                      <button
                        data-agent-confirm={`Fire ${Math.round(z.p1_shot_sec)}s P1-sized shot on ${room.config.name} ${z.name}`}
                        onClick={() => handleShot(z.id)}
                        className="inline-flex flex-1 items-center justify-center gap-1 rounded-lg bg-emerald-600/90 px-2.5 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500"
                      >
                        <Play className="h-3 w-3" />
                        Shot ({Math.round(z.p1_shot_sec)}s)
                      </button>
                    </div>
                  </div>
                );
              })}
            </div>

            {/* Latest Brain Diagnosis Card */}
            <div className="rounded-xl border border-cyan-500/25 bg-cyan-950/20 p-4">
              <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
                <div className="flex items-center gap-2">
                  <Brain className="h-4 w-4 text-cyan-300" />
                  <h3 className="text-xs font-semibold uppercase tracking-wide text-cyan-200">
                    Latest Frontier Brain Diagnosis
                  </h3>
                  {room.latest_brain_run && (
                    <span className="rounded border border-cyan-500/30 bg-cyan-500/15 px-1.5 py-0.5 font-mono text-[10px] text-cyan-200">
                      {room.latest_brain_run.trigger} · {room.latest_brain_run.tools.length} tools
                    </span>
                  )}
                </div>
                <button
                  onClick={() => setTab("brain")}
                  className="text-xs font-medium text-cyan-300 hover:underline"
                >
                  Open Brain &amp; Playbook →
                </button>
              </div>
              <p className="text-sm leading-relaxed text-zinc-200">
                {room.latest_brain_run?.diagnosis ? (
                  <BoldText text={room.latest_brain_run.diagnosis} />
                ) : (
                  "No Brain diagnosis recorded yet for this room. Open Frontier Brain & Playbook to add an API key and run Diagnose Room Now."
                )}
              </p>
            </div>

            {/* Bottom Row: Shots & Events */}
            <div className="grid gap-4 lg:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <h3 className="mb-2.5 text-xs font-semibold uppercase tracking-wide text-zinc-400">
                  Recent Shots
                </h3>
                <div className="space-y-1.5 text-xs">
                  {room.recent_shots.slice(0, 8).map((s) => (
                    <div
                      key={s.id}
                      className="flex items-center justify-between gap-2 rounded-lg border border-zinc-800/70 bg-zinc-950/60 px-2.5 py-1.5"
                    >
                      <div className="min-w-0">
                        <span className="font-semibold text-zinc-200">{s.zone_name}</span>{" "}
                        <span className="text-zinc-500">· {s.reason}</span>
                      </div>
                      <div className="shrink-0 font-mono text-[11px] tabular-nums text-zinc-300">
                        {Math.round(s.delivered_ml)} mL · {s.duration_s.toFixed(0)}s ·{" "}
                        <span className="text-zinc-500">{fmtShortTime(s.started_at)}</span>
                      </div>
                    </div>
                  ))}
                  {room.recent_shots.length === 0 && (
                    <div className="text-xs text-zinc-500">No shots recorded yet.</div>
                  )}
                </div>
              </div>

              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <h3 className="mb-2.5 text-xs font-semibold uppercase tracking-wide text-zinc-400">
                  Events &amp; Audit Log
                </h3>
                <div className="space-y-1.5 text-xs">
                  {room.recent_events.slice(0, 8).map((ev) => (
                    <div
                      key={ev.id}
                      className="flex items-start justify-between gap-2 rounded-lg border border-zinc-800/70 bg-zinc-950/60 px-2.5 py-1.5"
                    >
                      <div className="min-w-0">
                        <span className="font-mono text-[10px] font-semibold uppercase text-cyan-300">
                          {ev.code}
                        </span>
                        <p className="text-zinc-300">{ev.message}</p>
                      </div>
                      {!ev.acked && (
                        <button
                          onClick={async () => {
                            await api.ackEvent(ev.id);
                            await refresh();
                          }}
                          className="shrink-0 rounded border border-zinc-700 px-1.5 py-0.5 text-[10px] text-zinc-400 hover:text-white"
                        >
                          Ack
                        </button>
                      )}
                    </div>
                  ))}
                  {room.recent_events.length === 0 && (
                    <div className="text-xs text-zinc-500">No events logged yet.</div>
                  )}
                </div>
              </div>
            </div>
          </div>
        )}

        {/* TAB 2: FRONTIER BRAIN & PLAYBOOK */}
        {tab === "brain" && (
          <BrainTab
            rooms={snap?.rooms || []}
            selectedRoomId={room?.config.id || null}
            onRefreshState={refresh}
          />
        )}

        {/* TAB 3: TANK & PERISTALTIC RACK */}
        {tab === "chemistry" && room && (
          <div className="space-y-4">
            <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
              <MetricCard
                label="Feed EC"
                value={room.feed_ec != null ? `${room.feed_ec.toFixed(2)} mS` : "—"}
                sub={`Band ${room.config.chemistry.target_ec_min.toFixed(1)}–${room.config.chemistry.target_ec_max.toFixed(1)}${room.feed_ec_failover ? " · BACKUP" : ""}`}
                accent="emerald"
              />
              <MetricCard
                label="Feed pH"
                value={room.feed_ph != null ? room.feed_ph.toFixed(2) : "—"}
                sub={`Band ${room.config.chemistry.target_ph_min.toFixed(1)}–${room.config.chemistry.target_ph_max.toFixed(1)}${room.feed_ph_failover ? " · BACKUP" : ""}`}
                accent="cyan"
              />
              <MetricCard
                label="Tank Level"
                value={room.tank_level_pct != null ? `${room.tank_level_pct.toFixed(0)}%` : "—"}
                sub={`${room.config.chemistry.tank_size_l} L batch tank`}
                accent="blue"
              />
              <MetricCard
                label="Recirc Interlock"
                value={`≥ ${room.config.chemistry.mix_min_watts} W`}
                sub={`${room.config.chemistry.mix_minutes} min mix before reading`}
                accent="amber"
              />
            </div>

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-cyan-500/30 bg-cyan-950/20 px-4 py-3 text-xs text-cyan-100">
              <div className="flex items-center gap-2.5">
                <CheckCircle2 className="h-4 w-4 shrink-0 text-cyan-300" />
                <span>
                  <strong>Brain-First Chemistry:</strong> Rigid blind EC boosters are gone. Every manual or AI-initiated dose still passes compiled Rust fuses (closed irrigation valves, recirculation watt interlock, single-dose &amp; daily budget caps).
                </span>
              </div>
              <button
                onClick={() => setTab("brain")}
                className="shrink-0 rounded-lg bg-cyan-600 px-3 py-1.5 font-semibold text-white hover:bg-cyan-500"
              >
                Ask Brain to Inspect Tank
              </button>
            </div>

            <div className="grid gap-4 md:grid-cols-2">
              {room.config.chemistry.pumps.map((p) => {
                const role = ROLE_LABELS[p.role];
                const pct =
                  p.stock_capacity_ml > 0
                    ? Math.min(100, (p.stock_remaining_ml / p.stock_capacity_ml) * 100)
                    : 0;
                const isPh = p.role === "balance_ph_up" || p.role === "ph_down";
                const cap = isPh
                  ? room.config.chemistry.max_ph_dose_ml
                  : room.config.chemistry.max_macro_dose_ml;
                const amounts = isPh ? [10, 25] : [10, 25, 100];

                return (
                  <div
                    key={p.id}
                    className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3"
                  >
                    <div className="flex items-start justify-between gap-2">
                      <div>
                        <span
                          className={`inline-block rounded-full border px-2 py-0.5 text-[10px] font-semibold uppercase ${role.color}`}
                        >
                          {role.badge}
                        </span>
                        <h3 className="mt-1.5 text-sm font-semibold text-white">{p.name}</h3>
                        <p className="font-mono text-[11px] text-zinc-500">{p.start_entity}</p>
                      </div>
                      <div className="text-right font-mono text-xs text-zinc-300">
                        <div>{(p.stock_remaining_ml / 1000).toFixed(1)} L left</div>
                        <div className="text-[10px] text-zinc-500">
                          Batch {p.batch_ml} mL · Cap {cap} mL
                        </div>
                      </div>
                    </div>

                    <div className="h-2 w-full overflow-hidden rounded-full bg-zinc-800">
                      <div
                        className="h-full rounded-full bg-emerald-500 transition-all"
                        style={{ width: `${pct}%` }}
                      />
                    </div>

                    <div className="flex flex-wrap items-center gap-2">
                      {amounts.map((ml) => {
                        const busyKey = `${p.id}:${ml}`;
                        const disabled = doseBusy !== null || ml > cap;
                        return (
                          <button
                            key={ml}
                            data-agent-confirm={`Dose ${ml} mL of ${p.name} in ${room.config.name} with recirculation interlock`}
                            disabled={disabled}
                            onClick={() => handleDose(p.id, ml)}
                            className="inline-flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 text-xs font-semibold text-zinc-100 transition hover:border-emerald-500/60 hover:text-emerald-200 disabled:opacity-40"
                          >
                            <Droplets className="h-3.5 w-3.5 text-cyan-400" />
                            {doseBusy === busyKey ? "Dosing…" : `+${ml} mL`}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                );
              })}
              {room.config.chemistry.pumps.length === 0 && (
                <div className="col-span-2 rounded-xl border border-dashed border-zinc-800 p-8 text-center text-sm text-zinc-500">
                  No peristaltic pumps configured for this room yet. Map them in Athena Curve &amp; Setup.
                </div>
              )}
            </div>
          </div>
        )}

        {/* TAB 4: ATHENA CURVE & SETUP */}
        {tab === "setup" && (
          <SetupTab
            initialRoom={addingNew || !room ? blankRoomTemplate() : room.config}
            entities={entities}
            notifyServices={notifyServices}
            onSaved={async (id) => {
              setAddingNew(false);
              setSelectedRoomId(id);
              await refresh();
            }}
            onDeleted={async () => {
              setAddingNew(false);
              setSelectedRoomId(null);
              await refresh();
            }}
            onAutoImported={async (ids) => {
              setAddingNew(false);
              if (ids.length > 0) setSelectedRoomId(ids[0]);
              await refresh();
            }}
          />
        )}
      </main>
    </div>
  );
}

function MetricCard({
  label,
  value,
  sub,
  accent,
}: {
  label: string;
  value: string;
  sub: string;
  accent: "emerald" | "cyan" | "blue" | "amber";
}) {
  const color =
    accent === "emerald"
      ? "text-emerald-300"
      : accent === "cyan"
        ? "text-cyan-300"
        : accent === "blue"
          ? "text-blue-300"
          : "text-amber-300";
  return (
    <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
      <div className="text-[11px] font-medium uppercase tracking-wide text-zinc-400">
        {label}
      </div>
      <div className={`mt-1 font-mono text-2xl font-bold tabular-nums ${color}`}>{value}</div>
      <div className="mt-0.5 text-[11px] text-zinc-500">{sub}</div>
    </div>
  );
}

export default App;
