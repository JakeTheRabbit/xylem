import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Droplets,
  FlaskConical,
  LockOpen,
  OctagonAlert,
  Play,
  Plus,
  Power,
  RefreshCw,
  Settings2,
  ShieldAlert,
  Sliders,
  Sparkles,
  Sprout,
  Square,
  Trash2,
  Wand2,
} from "lucide-react";
import { api, wsStreamUrl } from "./api";
import { AthenaCurveChart } from "./components/AthenaCurveChart";
import {
  STAGE_PRESETS,
  type CurvePreview,
  type EntityPickerItem,
  type PumpRole,
  type RoomConfig,
  type RoomLiveView,
  type SensorDeadMode,
  type SystemSnapshot,
} from "./types";

type Tab = "live" | "chemistry" | "recipe" | "setup";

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
    lights_on: "22:00",
    lights_off: "10:00",
    media_litres: 8.3,
    flow_lph_per_plant: 2.4,
    strategy: { ...STAGE_PRESETS.bulk.strategy },
    hardware: {
      pump: "",
      mainline: "",
      max_shot_sec: 900,
      zones: [
        { id: 1, name: "Row 1", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
        { id: 2, name: "Row 2", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
        { id: 3, name: "Row 3", valve: "", vwc_sensor: "", ec_sensor: "", flow_multiplier: 1.0 },
      ],
    },
    hard_stops: { low_float: null, leak_sensors: [], hold_switches: [] },
    alerts: {
      feed_ec: null,
      feed_ph: null,
      tank_level_sensor: "",
      sump_power: null,
      notify_service: "",
    },
    self_heal: {
      enabled: true,
      refill_action: "",
      full_float_entity: "",
      max_fill_min: 20,
      auto_clear_zombie_holds: true,
      zombie_hold_min: 35,
      backup_feed_ec: "",
      backup_feed_ph: "",
      ph_down_action: "",
      ph_up_action: "",
      mix_wait_min: 5,
      toxic_ph_min: 4.3,
      toxic_ph_max: 7.8,
      peer_row_vwc_inference: true,
      sensor_node_restarts: [],
      pump_power_sensor: "",
      backup_pump: "",
    },
    chemistry: {
      autopilot_enabled: true,
      tank_size_l: 200,
      mix_pump: "",
      mix_valve: "",
      mix_power_sensor: "",
      mix_min_watts: 80,
      mix_minutes: 4,
      auto_ph_enabled: true,
      target_ph_min: 5.8,
      target_ph_max: 6.2,
      ml_per_01_ph: 8.0,
      max_ph_dose_ml: 35,
      max_tries_per_episode: 3,
      auto_ec_enabled: true,
      target_ec_min: 2.4,
      target_ec_max: 3.2,
      ml_per_01_ec_total: 40,
      fill_valve: "",
      full_sensor: "",
      full_state: "on",
      pumps: [],
    },
  };
}

export function App() {
  const [snap, setSnap] = useState<SystemSnapshot | null>(null);
  const [selectedRoomId, setSelectedRoomId] = useState<string>("");
  const [tab, setTab] = useState<Tab>(() => {
    const p = new URLSearchParams(window.location.search).get("tab");
    if (p === "chemistry" || p === "recipe" || p === "setup" || p === "live") return p;
    return "live";
  });
  const [toast, setToast] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [entities, setEntities] = useState<EntityPickerItem[]>([]);
  const [notifyServices, setNotifyServices] = useState<string[]>([]);

  const [recipeDraft, setRecipeDraft] = useState<RoomConfig | null>(null);
  const [recipePreview, setRecipePreview] = useState<CurvePreview | null>(null);
  const [chemDraft, setChemDraft] = useState<RoomConfig | null>(null);
  const [setupDraft, setSetupDraft] = useState<RoomConfig | null>(null);
  const [creatingNew, setCreatingNew] = useState(false);

  const notify = (kind: "ok" | "err", text: string) => {
    setToast({ kind, text });
    setTimeout(() => setToast(null), 4000);
  };

  useEffect(() => {
    let ws: WebSocket | null = null;
    let timer: number | undefined;

    const connect = () => {
      api
        .getState()
        .then((s) => setSnap(s))
        .catch(() => {});

      ws = new WebSocket(wsStreamUrl());
      ws.onmessage = (ev) => {
        try {
          setSnap(JSON.parse(ev.data) as SystemSnapshot);
        } catch {
          // ignore
        }
      };
      ws.onclose = () => {
        timer = window.setTimeout(connect, 2500);
      };
    };

    connect();
    api
      .getHaEntities()
      .then((r) => {
        setEntities(r.entities);
        setNotifyServices(r.notify_services);
      })
      .catch(() => {});

    return () => {
      if (timer) clearTimeout(timer);
      ws?.close();
    };
  }, []);

  useEffect(() => {
    if (!snap) return;
    if (snap.rooms.length === 0 && !creatingNew) {
      setCreatingNew(true);
      setSetupDraft(blankRoomTemplate());
      setTab("setup");
      return;
    }
    if (
      !creatingNew &&
      snap.rooms.length > 0 &&
      !snap.rooms.some((r) => r.config.id === selectedRoomId)
    ) {
      setSelectedRoomId(snap.rooms[0].config.id);
    }
  }, [snap, selectedRoomId, creatingNew]);

  const activeRoom: RoomLiveView | undefined = useMemo(
    () => snap?.rooms.find((r) => r.config.id === selectedRoomId),
    [snap, selectedRoomId]
  );

  useEffect(() => {
    if (!activeRoom || creatingNew) return;
    setRecipeDraft(structuredClone(activeRoom.config));
    setRecipePreview(activeRoom.preview);
    setChemDraft(structuredClone(activeRoom.config));
    setSetupDraft(structuredClone(activeRoom.config));
  }, [activeRoom?.config.id, tab, creatingNew]);

  useEffect(() => {
    if (tab !== "recipe" || !recipeDraft) return;
    const handle = window.setTimeout(() => {
      api
        .previewCurve(recipeDraft)
        .then(setRecipePreview)
        .catch(() => {});
    }, 60);
    return () => clearTimeout(handle);
  }, [tab, recipeDraft]);

  if (!snap) {
    return (
      <div className="flex min-h-screen items-center justify-center bg-zinc-950 text-zinc-400">
        <div className="flex items-center gap-2.5 text-sm">
          <Sprout className="h-5 w-5 animate-pulse text-emerald-400" />
          Connecting to Xylem Autopilot…
        </div>
      </div>
    );
  }

  const switchEntities = entities.filter((e) =>
    ["switch", "valve", "input_boolean", "button", "input_button", "script"].includes(e.domain)
  );
  const sensorEntities = entities.filter((e) => e.domain === "sensor");
  const binaryEntities = entities.filter((e) =>
    ["binary_sensor", "input_boolean", "switch"].includes(e.domain)
  );
  const numberEntities = entities.filter((e) =>
    ["number", "input_number"].includes(e.domain)
  );

  return (
    <div className="min-h-screen bg-zinc-950 text-zinc-100">
      {/* TOP COMMAND HEADER */}
      <header className="sticky top-0 z-20 border-b border-zinc-800/80 bg-zinc-950/95 backdrop-blur">
        <div className="mx-auto flex max-w-6xl flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="flex items-center gap-3">
            <div className="flex h-9 w-9 items-center justify-center rounded-xl bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/35">
              <Sprout className="h-5 w-5" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <span className="text-sm font-bold tracking-tight text-white">XYLEM</span>
                <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-300">
                  AUTOPILOT v{snap.version}
                </span>
                {snap.global_shadow && (
                  <span className="rounded-full border border-amber-500/40 bg-amber-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-amber-300">
                    SHADOW DRY-RUN
                  </span>
                )}
              </div>
              <div className="text-[11px] text-zinc-400">
                {snap.ha_mode === "demo_simulator"
                  ? "Self-Healing Irrigation & Tank Chemistry Autopilot · 0 HA Helper Entities"
                  : snap.ha_connected
                    ? "Home Assistant I/O Bus Connected · Closed-Loop Irrigation & Chemistry Active"
                    : "Home Assistant Disconnected"}
              </div>
            </div>
          </div>

          {/* ROOM PILLS + 1-CLICK HA AUTO-IMPORT */}
          <div className="flex flex-wrap items-center gap-1.5">
            {snap.rooms.map((r) => {
              const selected = !creatingNew && r.config.id === selectedRoomId;
              return (
                <button
                  key={r.config.id}
                  onClick={() => {
                    setCreatingNew(false);
                    setSelectedRoomId(r.config.id);
                  }}
                  className={`flex items-center gap-1.5 rounded-lg border px-3 py-1.5 text-xs font-semibold transition ${
                    selected
                      ? "border-emerald-500/70 bg-emerald-500/15 text-emerald-300"
                      : "border-zinc-800 bg-zinc-900/70 text-zinc-300 hover:border-zinc-700"
                  }`}
                >
                  <span
                    className={`h-2 w-2 rounded-full ${
                      r.hard_stop
                        ? "bg-red-500"
                        : r.active_chemistry || r.active_remedy
                          ? "animate-pulse bg-cyan-400"
                          : r.effective_shadow
                            ? "bg-amber-400"
                            : "bg-emerald-400"
                    }`}
                  />
                  {r.config.name}
                </button>
              );
            })}
            <button
              data-agent-confirm="Auto-discover and import F1 and F2 rooms & peristaltic pumps from Home Assistant"
              onClick={() =>
                api
                  .autoImportHa()
                  .then((res) =>
                    notify(
                      "ok",
                      res.imported.length > 0
                        ? `Auto-imported ${res.imported.join(", ").toUpperCase()} from Home Assistant`
                        : "Scanned Home Assistant entities"
                    )
                  )
                  .catch((e) => notify("err", e.message))
              }
              className="flex items-center gap-1 rounded-lg border border-cyan-500/40 bg-cyan-500/10 px-2.5 py-1.5 text-xs font-semibold text-cyan-300 hover:bg-cyan-500/20"
            >
              <Wand2 className="h-3.5 w-3.5" />
              Auto-Import HA
            </button>
            <button
              onClick={() => {
                setCreatingNew(true);
                setSetupDraft(blankRoomTemplate());
                setTab("setup");
              }}
              className="flex items-center gap-1 rounded-lg border border-dashed border-zinc-700 px-2.5 py-1.5 text-xs font-medium text-zinc-300 hover:border-emerald-500/50 hover:text-emerald-300"
            >
              <Plus className="h-3.5 w-3.5" />
              Room
            </button>
          </div>
        </div>

        {/* 4 NAVIGATION TABS */}
        {!creatingNew && activeRoom && (
          <div className="mx-auto flex max-w-6xl gap-1 overflow-x-auto px-4 pb-2">
            {(
              [
                { id: "live", label: "1. Live Room", icon: Activity },
                { id: "chemistry", label: "2. Tank & pH / EC Autopilot", icon: FlaskConical },
                { id: "recipe", label: "3. Athena P1/P2/P3 Curve", icon: Sliders },
                { id: "setup", label: "4. Setup & Self-Heal", icon: Settings2 },
              ] as const
            ).map((item) => {
              const Icon = item.icon;
              const active = tab === item.id;
              return (
                <button
                  key={item.id}
                  onClick={() => setTab(item.id)}
                  className={`flex shrink-0 items-center gap-1.5 rounded-lg px-3.5 py-1.5 text-xs font-semibold transition ${
                    active
                      ? "bg-zinc-800 text-white shadow-sm ring-1 ring-zinc-700"
                      : "text-zinc-400 hover:bg-zinc-900 hover:text-zinc-200"
                  }`}
                >
                  <Icon className="h-3.5 w-3.5" />
                  {item.label}
                </button>
              );
            })}
          </div>
        )}
      </header>

      {/* TOAST */}
      {toast && (
        <div className="fixed right-4 bottom-4 z-50">
          <div
            className={`flex items-center gap-2 rounded-lg border px-3.5 py-2.5 text-xs font-medium shadow-lg ${
              toast.kind === "ok"
                ? "border-emerald-500/40 bg-zinc-900 text-emerald-300"
                : "border-red-500/40 bg-zinc-900 text-red-300"
            }`}
          >
            {toast.kind === "ok" ? (
              <CheckCircle2 className="h-4 w-4" />
            ) : (
              <AlertTriangle className="h-4 w-4" />
            )}
            {toast.text}
          </div>
        </div>
      )}

      <main className="mx-auto max-w-6xl space-y-4 px-4 py-5">
        {/* ==================== TAB 1: LIVE ROOM ==================== */}
        {!creatingNew && tab === "live" && activeRoom && (
          <div className="space-y-4">
            {/* HERO ROOM BAR */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="space-y-1.5">
                <div className="flex flex-wrap items-center gap-2">
                  <h1 className="text-lg font-bold text-white">{activeRoom.config.name}</h1>
                  <span
                    className={`rounded-full border px-2.5 py-0.5 font-mono text-[11px] font-semibold uppercase ${
                      activeRoom.preview.steering_mode === "Generative"
                        ? "border-amber-500/40 bg-amber-500/15 text-amber-300"
                        : "border-emerald-500/40 bg-emerald-500/15 text-emerald-300"
                    }`}
                  >
                    {activeRoom.config.strategy.stage} · {activeRoom.preview.steering_mode}
                  </span>
                  {activeRoom.zones[0]?.eval && (
                    <span className="rounded-full border border-blue-500/40 bg-blue-500/15 px-2.5 py-0.5 font-mono text-[11px] font-semibold text-blue-300">
                      {activeRoom.zones[0].eval.phase.replace("_", " ").toUpperCase()}
                    </span>
                  )}
                  <span className="rounded-full border border-cyan-500/40 bg-cyan-500/10 px-2.5 py-0.5 font-mono text-[11px] text-cyan-300">
                    SELF-HEAL &amp; pH AUTOPILOT ON
                  </span>
                </div>

                {/* Live Tank / Chemistry / Lights Strip */}
                <div className="flex flex-wrap items-center gap-3 text-xs text-zinc-400">
                  <span>
                    Photoperiod:{" "}
                    <strong className="font-mono text-zinc-200">
                      {activeRoom.config.lights_on} → {activeRoom.config.lights_off}
                    </strong>
                  </span>
                  {activeRoom.tank_level_pct != null && (
                    <span>
                      Batch Tank:{" "}
                      <strong className="font-mono text-emerald-300">
                        {activeRoom.tank_level_pct.toFixed(0)}%
                      </strong>
                    </span>
                  )}
                  {activeRoom.feed_ph != null && (
                    <button
                      onClick={() => setTab("chemistry")}
                      className="flex items-center gap-1 rounded border border-zinc-800 bg-zinc-950/80 px-2 py-0.5 hover:border-cyan-500/50"
                    >
                      <span>Feed pH:</span>
                      <strong
                        className={`font-mono ${
                          activeRoom.feed_ph < activeRoom.config.chemistry.target_ph_min ||
                          activeRoom.feed_ph > activeRoom.config.chemistry.target_ph_max
                            ? "text-amber-300"
                            : "text-emerald-300"
                        }`}
                      >
                        {activeRoom.feed_ph.toFixed(2)}
                      </strong>
                      <span className="font-mono text-[10px] text-zinc-500">
                        [{activeRoom.config.chemistry.target_ph_min.toFixed(1)}–
                        {activeRoom.config.chemistry.target_ph_max.toFixed(1)}]
                      </span>
                    </button>
                  )}
                  {activeRoom.feed_ec != null && (
                    <button
                      onClick={() => setTab("chemistry")}
                      className="flex items-center gap-1 rounded border border-zinc-800 bg-zinc-950/80 px-2 py-0.5 hover:border-cyan-500/50"
                    >
                      <span>Feed EC:</span>
                      <strong className="font-mono text-emerald-300">
                        {activeRoom.feed_ec.toFixed(2)} mS
                      </strong>
                      <span className="font-mono text-[10px] text-zinc-500">
                        [{activeRoom.config.chemistry.target_ec_min.toFixed(1)}–
                        {activeRoom.config.chemistry.target_ec_max.toFixed(1)}]
                      </span>
                    </button>
                  )}
                </div>
              </div>

              <div className="flex items-center gap-2">
                {activeRoom.active_shot && (
                  <button
                    data-agent-confirm="Emergency stop active irrigation shot"
                    onClick={() =>
                      api
                        .stopRoom(activeRoom.config.id)
                        .then(() => notify("ok", "Stopped active shot"))
                        .catch((e) => notify("err", e.message))
                    }
                    className="flex items-center gap-1.5 rounded-lg bg-red-600 px-3.5 py-2 text-xs font-bold text-white shadow hover:bg-red-500"
                  >
                    <Square className="h-3.5 w-3.5 fill-current" />
                    STOP NOW
                  </button>
                )}
                <button
                  data-agent-confirm={`Toggle ${activeRoom.config.name} master irrigation switch`}
                  onClick={() =>
                    api
                      .toggleRoom(activeRoom.config.id, !activeRoom.config.enabled)
                      .then(() =>
                        notify(
                          "ok",
                          `Master switch turned ${!activeRoom.config.enabled ? "ON" : "OFF"}`
                        )
                      )
                      .catch((e) => notify("err", e.message))
                  }
                  className={`flex items-center gap-2 rounded-lg border px-4 py-2 text-xs font-bold transition ${
                    activeRoom.config.enabled
                      ? "border-emerald-500 bg-emerald-500/20 text-emerald-300 hover:bg-emerald-500/30"
                      : "border-zinc-700 bg-zinc-800 text-zinc-300 hover:border-zinc-600"
                  }`}
                >
                  <Power className="h-4 w-4" />
                  {activeRoom.config.enabled ? "MASTER LIVE" : "MASTER OFF"}
                </button>
              </div>
            </div>

            {/* ACTIVE CLOSED-LOOP CHEMISTRY AUTOPILOT BANNER */}
            {activeRoom.active_chemistry && (
              <div className="rounded-xl border border-cyan-500/60 bg-cyan-950/30 p-3.5">
                <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
                  <span className="flex items-center gap-2 font-semibold text-cyan-300">
                    <FlaskConical className="h-4 w-4 animate-pulse" />
                    Closed-Loop Chemistry Autopilot: {activeRoom.active_chemistry.summary}
                  </span>
                  <span className="font-mono text-cyan-200">
                    {activeRoom.active_chemistry.step} (
                    {activeRoom.active_chemistry.elapsed_s.toFixed(0)}s /{" "}
                    {activeRoom.active_chemistry.total_est_s.toFixed(0)}s)
                  </span>
                </div>
              </div>
            )}

            {/* ACTIVE SELF-HEALING REMEDIATION BANNER */}
            {activeRoom.active_remedy && (
              <div className="flex items-center gap-2.5 rounded-xl border border-cyan-500/50 bg-cyan-950/30 p-3.5 text-xs text-cyan-100">
                <Sparkles className="h-4 w-4 shrink-0 text-cyan-400" />
                <div>
                  <strong className="font-semibold text-cyan-300">Self-Heal Active: </strong>
                  {activeRoom.active_remedy}
                </div>
              </div>
            )}

            {/* HARD STOP BANNER */}
            {activeRoom.hard_stop && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/60 bg-red-950/40 p-3.5 text-sm text-red-200">
                <div className="flex items-center gap-2.5">
                  <OctagonAlert className="h-5 w-5 shrink-0 text-red-400" />
                  <div>
                    <strong className="font-semibold">Hard Stop: </strong>
                    {activeRoom.hard_stop.kind === "master_off" &&
                      "Room Master Switch is OFF."}
                    {activeRoom.hard_stop.kind === "manual_hold" &&
                      `Paused by hold switch (${activeRoom.hard_stop.entity}).`}
                    {activeRoom.hard_stop.kind === "hardware_fault" &&
                      activeRoom.hard_stop.reason}
                  </div>
                </div>
                {activeRoom.hard_stop.kind === "hardware_fault" &&
                  activeRoom.hard_stop.latched && (
                    <button
                      data-agent-confirm="Clear latched hardware fault"
                      onClick={() =>
                        api
                          .clearFault(activeRoom.config.id)
                          .then(() => notify("ok", "Cleared latched fault"))
                          .catch((e) => notify("err", e.message))
                      }
                      className="rounded-lg border border-red-400/50 bg-red-500/20 px-3 py-1.5 text-xs font-bold text-red-100 hover:bg-red-500/30"
                    >
                      Clear Fault
                    </button>
                  )}
              </div>
            )}

            {/* ACTIVE IRRIGATION SHOT PROGRESS */}
            {activeRoom.active_shot && (
              <div className="rounded-xl border border-emerald-500/50 bg-emerald-950/25 p-3.5">
                <div className="flex items-center justify-between text-xs">
                  <span className="flex items-center gap-2 font-semibold text-emerald-300">
                    <Droplets className="h-4 w-4 animate-bounce" />
                    Watering {activeRoom.active_shot.zone_name} ({activeRoom.active_shot.reason})
                  </span>
                  <span className="font-mono text-zinc-200 tabular-nums">
                    {activeRoom.active_shot.elapsed_s.toFixed(0)}s /{" "}
                    {activeRoom.active_shot.target_s.toFixed(0)}s (
                    {Math.round(activeRoom.active_shot.target_ml)} mL)
                  </span>
                </div>
                <div className="mt-2 h-2 w-full overflow-hidden rounded-full bg-zinc-800">
                  <div
                    className="h-full bg-emerald-400 transition-all"
                    style={{
                      width: `${Math.min(
                        100,
                        (activeRoom.active_shot.elapsed_s /
                          Math.max(1, activeRoom.active_shot.target_s)) *
                          100
                      )}%`,
                    }}
                  />
                </div>
              </div>
            )}

            {/* NON-BLOCKING ALERTS */}
            {activeRoom.alerts.length > 0 && (
              <div className="space-y-1.5 rounded-xl border border-amber-500/40 bg-amber-950/25 p-3.5">
                <div className="flex items-center gap-2 text-xs font-bold tracking-wide text-amber-300 uppercase">
                  <ShieldAlert className="h-4 w-4" />
                  Non-Blocking Telemetry — Autopilot Corrects Chemistry Without Starving Plants
                </div>
                {activeRoom.alerts.map((a) => (
                  <div key={a.key} className="text-xs text-amber-100/90">
                    • <span className="font-mono text-[11px] text-amber-300">[{a.code}]</span>{" "}
                    {a.message}
                  </div>
                ))}
              </div>
            )}

            {/* 1-CLICK ATHENA STAGE BAR */}
            <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
              {(["veg", "stretch", "bulk", "finish"] as const).map((stKey) => {
                const info = STAGE_PRESETS[stKey];
                const isCur = activeRoom.config.strategy.stage === stKey;
                return (
                  <button
                    key={stKey}
                    data-agent-confirm={`Switch ${activeRoom.config.name} preset stage to ${info.title}`}
                    onClick={() =>
                      api
                        .setStage(activeRoom.config.id, stKey)
                        .then(() => notify("ok", `Switched to ${info.title}`))
                        .catch((e) => notify("err", e.message))
                    }
                    className={`rounded-xl border p-2.5 text-left transition ${
                      isCur
                        ? "border-emerald-500/70 bg-emerald-500/10 ring-1 ring-emerald-500/40"
                        : "border-zinc-800 bg-zinc-900/50 hover:border-zinc-700"
                    }`}
                  >
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-bold text-zinc-100">{info.title}</span>
                      <span className="font-mono text-[10px] text-zinc-400">{info.targetDb} DB</span>
                    </div>
                    <div className="mt-0.5 text-[11px] text-zinc-400">{info.steering}</div>
                  </button>
                );
              })}
            </div>

            {/* 24-HOUR CURVE */}
            <AthenaCurveChart
              preview={activeRoom.preview}
              lightsOn={activeRoom.config.lights_on}
              lightsOff={activeRoom.config.lights_off}
              emergencyFloor={activeRoom.config.strategy.emergency_vwc_floor}
              p1DelayMin={activeRoom.config.strategy.p1_delay_min}
              p3CutoffMin={activeRoom.config.strategy.p3_cutoff_min}
            />

            {/* ZONE CARDS */}
            <div className="grid gap-3 md:grid-cols-3">
              {activeRoom.zones.map((z) => (
                <div
                  key={z.id}
                  className="flex flex-col justify-between rounded-xl border border-zinc-800 bg-zinc-900/60 p-4"
                >
                  <div>
                    <div className="flex items-center justify-between">
                      <div className="flex items-center gap-1.5">
                        <h3 className="text-sm font-bold text-white">{z.name}</h3>
                        {z.peer_healed_note && (
                          <span className="rounded bg-cyan-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-cyan-300">
                            PEER-STEERED
                          </span>
                        )}
                        {z.isolated_fault && (
                          <span className="rounded bg-red-500/20 px-1.5 py-0.5 font-mono text-[10px] font-semibold text-red-300">
                            ISOLATED
                          </span>
                        )}
                      </div>
                      <span className="font-mono text-[11px] text-zinc-400">
                        {Math.round(z.p1_shot_ml)} mL · {Math.round(z.p1_shot_sec)}s
                      </span>
                    </div>

                    <div className="mt-3 grid grid-cols-3 gap-2">
                      <div className="rounded-lg bg-zinc-950/80 p-2.5">
                        <div className="text-[10px] text-zinc-400 uppercase">VWC</div>
                        <div className="mt-0.5 font-mono text-lg font-bold text-white tabular-nums">
                          {z.vwc != null ? `${z.vwc.toFixed(1)}%` : "Timed"}
                        </div>
                      </div>
                      <div className="rounded-lg bg-zinc-950/80 p-2.5">
                        <div className="text-[10px] text-zinc-400 uppercase">Pore EC</div>
                        <div className="mt-0.5 font-mono text-lg font-bold text-zinc-100 tabular-nums">
                          {z.ec != null ? z.ec.toFixed(1) : "—"}
                        </div>
                      </div>
                      <div className="rounded-lg bg-zinc-950/80 p-2.5">
                        <div className="text-[10px] text-zinc-400 uppercase">Today</div>
                        <div className="mt-0.5 font-mono text-lg font-bold text-emerald-400 tabular-nums">
                          {(z.runtime.delivered_ml_today / 1000).toFixed(2)}L
                        </div>
                      </div>
                    </div>

                    <div className="mt-2.5 flex items-center justify-between text-[11px] text-zinc-400">
                      <span>
                        Shots: <strong className="text-zinc-200">{z.runtime.p1_shots_today}</strong>{" "}
                        P1 · <strong className="text-zinc-200">{z.runtime.p2_shots_today}</strong> P2
                      </span>
                      {z.runtime.overnight_dryback_pct != null && (
                        <span>
                          Overnight DB:{" "}
                          <strong className="font-mono text-emerald-300">
                            {z.runtime.overnight_dryback_pct.toFixed(1)}%
                          </strong>
                        </span>
                      )}
                    </div>

                    <div className="mt-2 rounded-lg border border-zinc-800/80 bg-zinc-950/60 px-2.5 py-1.5 text-xs text-zinc-300">
                      {z.eval?.status_line ?? "Ready"}
                    </div>
                  </div>

                  <div className="mt-3 flex gap-2">
                    <button
                      data-agent-confirm={`Fire full manual shot (${Math.round(z.p1_shot_sec)}s) on ${z.name}`}
                      onClick={() =>
                        api
                          .fireManualShot(activeRoom.config.id, z.id)
                          .then(() => notify("ok", `Started shot on ${z.name}`))
                          .catch((e) => notify("err", e.message))
                      }
                      className="flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-zinc-700 bg-zinc-800 py-1.5 text-xs font-semibold text-zinc-100 hover:border-emerald-500/60"
                    >
                      <Play className="h-3.5 w-3.5 text-emerald-400" />
                      Fire Shot
                    </button>
                    <button
                      data-agent-confirm={`Run 5-second valve test on ${z.name}`}
                      onClick={() =>
                        api
                          .fireManualShot(activeRoom.config.id, z.id, 5)
                          .then(() => notify("ok", `5s valve test started on ${z.name}`))
                          .catch((e) => notify("err", e.message))
                      }
                      className="rounded-lg border border-zinc-800 bg-zinc-950 px-2.5 py-1.5 text-xs font-medium text-zinc-400 hover:border-zinc-700 hover:text-zinc-200"
                    >
                      5s Test
                    </button>
                  </div>
                </div>
              ))}
            </div>

            {/* RECENT SHOTS & SELF-HEAL LEDGER */}
            <div className="grid gap-3 md:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h3 className="mb-2.5 text-xs font-bold tracking-wider text-zinc-400 uppercase">
                  Recent Irrigation Shots
                </h3>
                {activeRoom.recent_shots.length === 0 ? (
                  <p className="text-xs text-zinc-500">No shots logged yet.</p>
                ) : (
                  <div className="max-h-56 space-y-1.5 overflow-y-auto pr-1 text-xs">
                    {activeRoom.recent_shots.map((s) => (
                      <div
                        key={s.id}
                        className="flex items-center justify-between rounded-lg bg-zinc-950/70 px-2.5 py-1.5"
                      >
                        <div>
                          <span className="font-semibold text-zinc-200">{s.zone_name}</span>{" "}
                          <span className="text-zinc-400">· {s.reason}</span>
                        </div>
                        <div className="font-mono text-[11px] text-zinc-300 tabular-nums">
                          {Math.round(s.delivered_ml)}mL ({s.duration_s.toFixed(0)}s) ·{" "}
                          <span
                            className={
                              s.status === "ok"
                                ? "text-emerald-400"
                                : s.status === "shadow"
                                  ? "text-amber-300"
                                  : "text-red-400"
                            }
                          >
                            {s.status}
                          </span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>

              <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h3 className="mb-2.5 text-xs font-bold tracking-wider text-zinc-400 uppercase">
                  Autonomous Self-Heal &amp; Chemistry Log
                </h3>
                {activeRoom.recent_events.length === 0 ? (
                  <p className="text-xs text-zinc-500">No events recorded yet.</p>
                ) : (
                  <div className="max-h-56 space-y-1.5 overflow-y-auto pr-1 text-xs">
                    {activeRoom.recent_events.map((ev) => (
                      <div
                        key={ev.id}
                        className="flex items-start justify-between gap-2 rounded-lg bg-zinc-950/70 px-2.5 py-1.5"
                      >
                        <div>
                          <span
                            className={`font-mono text-[10px] font-bold ${
                              ev.severity === "critical"
                                ? "text-red-400"
                                : ev.severity === "heal"
                                  ? "text-cyan-300"
                                  : ev.severity === "warning"
                                    ? "text-amber-300"
                                    : "text-emerald-400"
                            }`}
                          >
                            [{ev.code}]
                          </span>{" "}
                          <span className="text-zinc-200">{ev.message}</span>
                        </div>
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* ==================== TAB 2: TANK & pH / EC AUTOPILOT ==================== */}
        {!creatingNew && tab === "chemistry" && activeRoom && chemDraft && (
          <div className="space-y-4">
            {/* TOP AUTOPILOT STATUS & 1-TAP TRIM */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div>
                <div className="flex items-center gap-2">
                  <h2 className="text-base font-bold text-white">
                    Closed-Loop Tank &amp; Chemistry Autopilot — {activeRoom.config.name}
                  </h2>
                  <span className="rounded-full border border-cyan-500/40 bg-cyan-500/15 px-2.5 py-0.5 font-mono text-[10px] font-bold text-cyan-300">
                    RECIRC WATT INTERLOCK ≥ {chemDraft.chemistry.mix_min_watts}W
                  </span>
                </div>
                <p className="mt-0.5 text-xs text-zinc-400">
                  Low pH automatically doses <strong>Athena Balance (pH Up)</strong>; high pH doses{" "}
                  <strong>pH Down</strong>; low EC boosts <strong>Core + Bloom</strong>; high EC
                  dilutes with <strong>RO water</strong> — all verified after recirculation mix.
                </p>
              </div>
              <div className="flex items-center gap-2">
                <button
                  data-agent-confirm={`Run immediate closed-loop pH/EC check and trim on ${activeRoom.config.name}`}
                  onClick={() =>
                    api
                      .triggerAutoTrim(activeRoom.config.id)
                      .then((r) =>
                        notify(
                          "ok",
                          r.action === "started"
                            ? "Started closed-loop tank trim & recirc mix"
                            : r.message || "Tank chemistry already in target band!"
                        )
                      )
                      .catch((e) => notify("err", e.message))
                  }
                  className="flex items-center gap-1.5 rounded-lg border border-cyan-500/50 bg-cyan-500/15 px-3.5 py-2 text-xs font-bold text-cyan-200 hover:bg-cyan-500/25"
                >
                  <RefreshCw className="h-3.5 w-3.5" />
                  Check &amp; Trim Now
                </button>
                <button
                  data-agent-confirm={`Save tank chemistry autopilot settings for ${chemDraft.name}`}
                  onClick={() =>
                    api
                      .saveRoom(chemDraft)
                      .then(() => notify("ok", "Saved Tank & Chemistry Autopilot settings"))
                      .catch((e) => notify("err", e.message))
                  }
                  className="rounded-lg bg-emerald-500 px-4 py-2 text-xs font-bold text-zinc-950 hover:bg-emerald-400"
                >
                  Save Chemistry
                </button>
              </div>
            </div>

            {/* LOCKED PH DOSER SAFETY BANNER (IF PROBE FROZE OR JUG EMPTY) */}
            {activeRoom.ph_doser_locked && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-amber-500/50 bg-amber-950/35 p-3.5 text-xs text-amber-100">
                <div className="flex items-center gap-2">
                  <AlertTriangle className="h-4 w-4 text-amber-400" />
                  <span>
                    <strong>Auto-pH Safety Lock:</strong> {activeRoom.ph_doser_locked} (Prevented
                    over-dosing tank. Irrigation continues safely.)
                  </span>
                </div>
                <button
                  data-agent-confirm="Unlock closed-loop pH Autopilot after checking stock jug and pH probe"
                  onClick={() =>
                    api
                      .unlockPh(activeRoom.config.id)
                      .then(() => notify("ok", "Unlocked closed-loop pH Autopilot"))
                      .catch((e) => notify("err", e.message))
                  }
                  className="flex items-center gap-1 rounded-lg border border-amber-400/50 bg-amber-500/20 px-3 py-1.5 font-bold text-amber-200 hover:bg-amber-500/30"
                >
                  <LockOpen className="h-3.5 w-3.5" />
                  Unlock Auto-pH
                </button>
              </div>
            )}

            {/* 3 CLOSED-LOOP TELEMETRY & TARGET CARDS */}
            <div className="grid gap-3 md:grid-cols-3">
              {/* TANK VOLUME & RECIRC LOOP */}
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-bold tracking-wider text-zinc-400 uppercase">
                    Batch Tank &amp; Recirc
                  </span>
                  <span className="font-mono text-xs text-emerald-400">
                    {chemDraft.chemistry.tank_size_l.toFixed(0)} L Tank
                  </span>
                </div>
                <div className="mt-2 flex items-baseline justify-between">
                  <div className="font-mono text-3xl font-bold text-white tabular-nums">
                    {activeRoom.tank_level_pct != null
                      ? `${activeRoom.tank_level_pct.toFixed(0)}%`
                      : "—"}
                  </div>
                  <div className="font-mono text-xs text-zinc-400">
                    {activeRoom.tank_level_pct != null
                      ? `${Math.round(
                          (activeRoom.tank_level_pct / 100) * chemDraft.chemistry.tank_size_l
                        )} L remaining`
                      : "Unmapped"}
                  </div>
                </div>
                <div className="mt-2.5 h-2.5 w-full overflow-hidden rounded-full bg-zinc-800">
                  <div
                    className="h-full rounded-full bg-gradient-to-r from-cyan-500 to-emerald-400"
                    style={{ width: `${Math.min(100, activeRoom.tank_level_pct ?? 0)}%` }}
                  />
                </div>
                <div className="mt-3 space-y-1 text-[11px] text-zinc-400">
                  <div>
                    Mix Valve:{" "}
                    <code className="text-zinc-200">
                      {chemDraft.chemistry.mix_valve || "None"}
                    </code>
                  </div>
                  <div>
                    Post-Dose Homogenize:{" "}
                    <strong className="text-zinc-200">
                      {chemDraft.chemistry.mix_minutes} min recirc
                    </strong>
                  </div>
                </div>
              </div>

              {/* CLOSED-LOOP pH AUTOPILOT CARD */}
              <div className="rounded-xl border border-cyan-500/30 bg-zinc-900/60 p-4">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-bold tracking-wider text-cyan-300 uppercase">
                    Closed-Loop pH Autopilot
                  </span>
                  <label className="flex items-center gap-1.5 text-xs text-zinc-300">
                    <input
                      type="checkbox"
                      checked={chemDraft.chemistry.auto_ph_enabled}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            auto_ph_enabled: e.target.checked,
                          },
                        })
                      }
                      className="h-3.5 w-3.5 accent-cyan-400"
                    />
                    Auto
                  </label>
                </div>
                <div className="mt-2 flex items-baseline justify-between">
                  <div className="font-mono text-3xl font-bold text-emerald-400 tabular-nums">
                    {activeRoom.feed_ph != null ? activeRoom.feed_ph.toFixed(2) : "—"}
                  </div>
                  <div className="text-right font-mono text-[11px] text-cyan-300">
                    Learned:{" "}
                    {(
                      activeRoom.learned_ml_per_01_ph ?? chemDraft.chemistry.ml_per_01_ph
                    ).toFixed(1)}{" "}
                    mL / 0.1 pH
                  </div>
                </div>
                <div className="mt-3 grid grid-cols-2 gap-2 text-xs">
                  <div>
                    <label className="text-[11px] text-zinc-400">Low Trigger (Balance ↑)</label>
                    <input
                      type="number"
                      step="0.05"
                      value={chemDraft.chemistry.target_ph_min}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            target_ph_min: parseFloat(e.target.value) || 5.8,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-[11px] text-zinc-400">High Trigger (Acid ↓)</label>
                    <input
                      type="number"
                      step="0.05"
                      value={chemDraft.chemistry.target_ph_max}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            target_ph_max: parseFloat(e.target.value) || 6.2,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono"
                    />
                  </div>
                </div>
              </div>

              {/* CLOSED-LOOP EC AUTOPILOT CARD */}
              <div className="rounded-xl border border-emerald-500/30 bg-zinc-900/60 p-4">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-bold tracking-wider text-emerald-300 uppercase">
                    Closed-Loop EC Autopilot
                  </span>
                  <label className="flex items-center gap-1.5 text-xs text-zinc-300">
                    <input
                      type="checkbox"
                      checked={chemDraft.chemistry.auto_ec_enabled}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            auto_ec_enabled: e.target.checked,
                          },
                        })
                      }
                      className="h-3.5 w-3.5 accent-emerald-400"
                    />
                    Auto
                  </label>
                </div>
                <div className="mt-2 flex items-baseline justify-between">
                  <div className="font-mono text-3xl font-bold text-emerald-400 tabular-nums">
                    {activeRoom.feed_ec != null ? `${activeRoom.feed_ec.toFixed(2)}` : "—"}
                    <span className="ml-1 text-sm font-normal text-zinc-400">mS/cm</span>
                  </div>
                  <div className="font-mono text-[11px] text-zinc-400">3:5 Core:Bloom Ratio</div>
                </div>
                <div className="mt-3 grid grid-cols-2 gap-2 text-xs">
                  <div>
                    <label className="text-[11px] text-zinc-400">Low Trigger (Boost ↑)</label>
                    <input
                      type="number"
                      step="0.1"
                      value={chemDraft.chemistry.target_ec_min}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            target_ec_min: parseFloat(e.target.value) || 2.2,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-[11px] text-zinc-400">High Trigger (RO Dilute ↓)</label>
                    <input
                      type="number"
                      step="0.1"
                      value={chemDraft.chemistry.target_ec_max}
                      onChange={(e) =>
                        setChemDraft({
                          ...chemDraft,
                          chemistry: {
                            ...chemDraft.chemistry,
                            target_ec_max: parseFloat(e.target.value) || 3.2,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono"
                    />
                  </div>
                </div>
              </div>
            </div>

            {/* ATHENA PRO LINE PERISTALTIC PUMP RACK */}
            <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h3 className="text-sm font-bold text-white">
                    Peristaltic Dosing Rack &amp; Stock Jugs
                  </h3>
                  <p className="text-xs text-zinc-400">
                    Writes exact mL to ESPHome <code>number.*</code>, fires <code>button.*</code>,
                    and restores batch recipe volumes automatically.
                  </p>
                </div>
                <button
                  onClick={() => {
                    const idx = chemDraft.chemistry.pumps.length + 1;
                    setChemDraft({
                      ...chemDraft,
                      chemistry: {
                        ...chemDraft.chemistry,
                        pumps: [
                          ...chemDraft.chemistry.pumps,
                          {
                            id: `pump_${idx}`,
                            name: `Pump ${idx}`,
                            role: "balance_ph_up",
                            volume_entity: "",
                            start_entity: "",
                            power_entity: "",
                            flow_ml_min: 120,
                            batch_ml: 100,
                            stock_capacity_ml: 20000,
                            stock_remaining_ml: 20000,
                          },
                        ],
                      },
                    });
                  }}
                  className="flex items-center gap-1 rounded-lg border border-zinc-700 px-2.5 py-1.5 text-xs font-semibold text-zinc-200 hover:border-emerald-500/50"
                >
                  <Plus className="h-3.5 w-3.5" /> Add Dosing Pump
                </button>
              </div>

              {activeRoom.config.chemistry.pumps.length === 0 ? (
                <p className="text-xs text-zinc-500">
                  No peristaltic pumps mapped yet. Click &ldquo;Auto-Import HA&rdquo; in the top bar
                  or &ldquo;Add Dosing Pump&rdquo;.
                </p>
              ) : (
                <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  {activeRoom.config.chemistry.pumps.map((p) => {
                    const roleMeta = ROLE_LABELS[p.role] ?? ROLE_LABELS.balance_ph_up;
                    const stockPct = Math.min(
                      100,
                      Math.max(0, (p.stock_remaining_ml / Math.max(1, p.stock_capacity_ml)) * 100)
                    );
                    return (
                      <div
                        key={p.id}
                        className="flex flex-col justify-between rounded-xl border border-zinc-800 bg-zinc-950/80 p-3.5"
                      >
                        <div>
                          <div className="flex items-start justify-between gap-2">
                            <div>
                              <div className="text-xs font-bold text-white">{p.name}</div>
                              <div className="mt-0.5 font-mono text-[10px] text-zinc-500">
                                {p.flow_ml_min.toFixed(0)} mL/min · Batch {p.batch_ml.toFixed(0)} mL
                              </div>
                            </div>
                            <span
                              className={`rounded border px-1.5 py-0.5 font-mono text-[9.5px] font-bold ${roleMeta.color}`}
                            >
                              {roleMeta.badge}
                            </span>
                          </div>

                          {/* Stock Tank Bar */}
                          <div className="mt-3">
                            <div className="flex justify-between font-mono text-[10.5px] text-zinc-400">
                              <span>Stock Remaining</span>
                              <span
                                className={
                                  stockPct < 15
                                    ? "font-bold text-red-400"
                                    : "text-zinc-200"
                                }
                              >
                                {(p.stock_remaining_ml / 1000).toFixed(1)}L /{" "}
                                {(p.stock_capacity_ml / 1000).toFixed(0)}L ({stockPct.toFixed(0)}%)
                              </span>
                            </div>
                            <div className="mt-1 h-2 w-full overflow-hidden rounded-full bg-zinc-800">
                              <div
                                className={`h-full rounded-full ${
                                  stockPct < 15
                                    ? "bg-red-500"
                                    : stockPct < 30
                                      ? "bg-amber-400"
                                      : "bg-emerald-400"
                                }`}
                                style={{ width: `${stockPct}%` }}
                              />
                            </div>
                          </div>
                        </div>

                        {/* Quick Micro-Dose Buttons */}
                        <div className="mt-3 flex gap-1.5">
                          {[10, 25, 100].map((amt) => (
                            <button
                              key={amt}
                              data-agent-confirm={`Dose ${amt} mL of ${p.name} into ${activeRoom.config.name} tank`}
                              onClick={() =>
                                api
                                  .manualDose(activeRoom.config.id, p.id, amt)
                                  .then(() => notify("ok", `Dosed ${amt} mL of ${p.name}`))
                                  .catch((e) => notify("err", e.message))
                              }
                              className="flex-1 rounded-lg border border-zinc-800 bg-zinc-900 py-1.5 font-mono text-[11px] font-semibold text-zinc-200 hover:border-cyan-500/50 hover:text-cyan-300"
                            >
                              +{amt}mL
                            </button>
                          ))}
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </div>
        )}

        {/* ==================== TAB 3: IRRIGATION RECIPE ==================== */}
        {!creatingNew && tab === "recipe" && recipeDraft && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div>
                <h2 className="text-base font-bold text-white">
                  Athena P1 / P2 / P3 Irrigation Curve — {recipeDraft.name}
                </h2>
                <p className="text-xs text-zinc-400">
                  Tap an Athena Handbook stage or drag any slider. Saving applies immediately and
                  never disarms the room.
                </p>
              </div>
              <button
                data-agent-confirm={`Save irrigation recipe for ${recipeDraft.name}`}
                onClick={() =>
                  api
                    .saveRoom(recipeDraft)
                    .then(() => {
                      notify("ok", "Saved irrigation recipe");
                      setTab("live");
                    })
                    .catch((e) => notify("err", e.message))
                }
                className="rounded-lg bg-emerald-500 px-4 py-2 text-xs font-bold text-zinc-950 shadow hover:bg-emerald-400"
              >
                Save Recipe
              </button>
            </div>

            <div className="grid gap-2.5 sm:grid-cols-2 lg:grid-cols-4">
              {(["veg", "stretch", "bulk", "finish"] as const).map((key) => {
                const p = STAGE_PRESETS[key];
                const active = recipeDraft.strategy.stage === key;
                return (
                  <button
                    key={key}
                    onClick={() =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...p.strategy },
                      })
                    }
                    className={`rounded-xl border p-3.5 text-left transition ${
                      active
                        ? "border-emerald-500 bg-emerald-500/10 ring-1 ring-emerald-500"
                        : "border-zinc-800 bg-zinc-900/50 hover:border-zinc-700"
                    }`}
                  >
                    <div className="flex items-center justify-between">
                      <span className="text-xs font-bold text-white">{p.title}</span>
                      <span
                        className={`rounded px-1.5 py-0.5 font-mono text-[10px] font-semibold ${
                          p.steering === "Generative"
                            ? "bg-amber-500/20 text-amber-300"
                            : "bg-emerald-500/20 text-emerald-300"
                        }`}
                      >
                        {p.steering}
                      </span>
                    </div>
                    <p className="mt-1.5 text-[11px] leading-snug text-zinc-400">{p.subtitle}</p>
                    <div className="mt-2 font-mono text-[10px] text-zinc-300">
                      DB {p.targetDb} · Runoff {p.runoff}
                    </div>
                  </button>
                );
              })}
            </div>

            <div className="grid gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 sm:grid-cols-2 lg:grid-cols-3">
              {(
                [
                  {
                    label: "1. P1 Morning Delay",
                    val: `${recipeDraft.strategy.p1_delay_min} min`,
                    min: 0,
                    max: 240,
                    step: 15,
                    cur: recipeDraft.strategy.p1_delay_min,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...recipeDraft.strategy, stage: "custom", p1_delay_min: v },
                      }),
                  },
                  {
                    label: "2. P1 Shot Size (% of Media)",
                    val: `${recipeDraft.strategy.p1_shot_pct.toFixed(1)}%`,
                    min: 1.0,
                    max: 8.0,
                    step: 0.5,
                    cur: recipeDraft.strategy.p1_shot_pct,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...recipeDraft.strategy, stage: "custom", p1_shot_pct: v },
                      }),
                  },
                  {
                    label: "3. P1 Max Ramp Shots",
                    val: `${recipeDraft.strategy.p1_max_shots} shots`,
                    min: 1,
                    max: 16,
                    step: 1,
                    cur: recipeDraft.strategy.p1_max_shots,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...recipeDraft.strategy, stage: "custom", p1_max_shots: v },
                      }),
                  },
                  {
                    label: "P1 Spacing Between Shots",
                    val: `${recipeDraft.strategy.p1_interval_min} min`,
                    min: 10,
                    max: 60,
                    step: 5,
                    cur: recipeDraft.strategy.p1_interval_min,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...recipeDraft.strategy, stage: "custom", p1_interval_min: v },
                      }),
                  },
                  {
                    label: "4. P2 Trigger Dryback (0 = Gen Off)",
                    val:
                      recipeDraft.strategy.p2_trigger_db_pct <= 0
                        ? "Off (Generative)"
                        : `${recipeDraft.strategy.p2_trigger_db_pct.toFixed(1)}% VWC drop`,
                    min: 0,
                    max: 10,
                    step: 0.5,
                    cur: recipeDraft.strategy.p2_trigger_db_pct,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: {
                          ...recipeDraft.strategy,
                          stage: "custom",
                          p2_trigger_db_pct: v,
                        },
                      }),
                  },
                  {
                    label: "5. P3 Pre-Dark Cutoff",
                    val: `${(recipeDraft.strategy.p3_cutoff_min / 60).toFixed(1)} h before dark`,
                    min: 30,
                    max: 480,
                    step: 30,
                    cur: recipeDraft.strategy.p3_cutoff_min,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: { ...recipeDraft.strategy, stage: "custom", p3_cutoff_min: v },
                      }),
                  },
                  {
                    label: "6. Emergency P3 VWC Floor",
                    val:
                      recipeDraft.strategy.emergency_vwc_floor <= 0
                        ? "Off"
                        : `${recipeDraft.strategy.emergency_vwc_floor.toFixed(0)}% VWC`,
                    min: 0,
                    max: 48,
                    step: 1,
                    cur: recipeDraft.strategy.emergency_vwc_floor,
                    set: (v: number) =>
                      setRecipeDraft({
                        ...recipeDraft,
                        strategy: {
                          ...recipeDraft.strategy,
                          stage: "custom",
                          emergency_vwc_floor: v,
                        },
                      }),
                  },
                ] as const
              ).map((s) => (
                <div
                  key={s.label}
                  className="rounded-lg border border-zinc-800/90 bg-zinc-950/70 p-3"
                >
                  <div className="flex items-center justify-between text-xs">
                    <span className="text-zinc-400">{s.label}</span>
                    <span className="font-mono font-bold text-zinc-100">{s.val}</span>
                  </div>
                  <input
                    type="range"
                    min={s.min}
                    max={s.max}
                    step={s.step}
                    value={s.cur}
                    onChange={(e) => s.set(parseFloat(e.target.value))}
                    className="mt-2 w-full accent-emerald-400"
                  />
                </div>
              ))}

              <div className="rounded-lg border border-zinc-800/90 bg-zinc-950/70 p-3">
                <div className="text-xs text-zinc-400">If All Room VWC Sensors Go Offline</div>
                <select
                  value={recipeDraft.strategy.sensor_dead_mode}
                  onChange={(e) =>
                    setRecipeDraft({
                      ...recipeDraft,
                      strategy: {
                        ...recipeDraft.strategy,
                        sensor_dead_mode: e.target.value as SensorDeadMode,
                      },
                    })
                  }
                  className="mt-1.5 w-full rounded border border-zinc-700 bg-zinc-900 px-2.5 py-1.5 text-xs text-zinc-100"
                >
                  <option value="timed_p1">Run Timed P1 Ramp + Alert Phone</option>
                  <option value="timed_p1_and_p2">Run Timed P1 + Timed P2 + Alert Phone</option>
                  <option value="hold_alert">Hold Shots &amp; Alert Phone</option>
                </select>
              </div>

              <label className="flex items-center gap-2.5 rounded-lg border border-zinc-800/90 bg-zinc-950/70 p-3 text-xs text-zinc-300">
                <input
                  type="checkbox"
                  checked={recipeDraft.strategy.p1_stop_on_plateau}
                  onChange={(e) =>
                    setRecipeDraft({
                      ...recipeDraft,
                      strategy: {
                        ...recipeDraft.strategy,
                        p1_stop_on_plateau: e.target.checked,
                      },
                    })
                  }
                  className="h-4 w-4 accent-emerald-400"
                />
                Stop P1 early when VWC plateaus at field capacity
              </label>
            </div>

            {recipePreview && (
              <>
                <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
                  <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-3">
                    <div className="text-[11px] text-zinc-400 uppercase">P1 Shot Volume</div>
                    <div className="mt-1 font-mono text-xl font-bold text-white">
                      {Math.round(recipePreview.p1_shot_ml)} mL
                    </div>
                  </div>
                  <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-3">
                    <div className="text-[11px] text-zinc-400 uppercase">P1 Valve Runtime</div>
                    <div className="mt-1 font-mono text-xl font-bold text-emerald-400">
                      {Math.round(recipePreview.p1_shot_sec)} s
                    </div>
                  </div>
                  <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-3">
                    <div className="text-[11px] text-zinc-400 uppercase">Est. Daily Water</div>
                    <div className="mt-1 font-mono text-xl font-bold text-white">
                      {recipePreview.total_litres_per_plant.toFixed(2)} L
                    </div>
                  </div>
                  <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-3">
                    <div className="text-[11px] text-zinc-400 uppercase">Expected Dryback</div>
                    <div className="mt-1 font-mono text-xl font-bold text-amber-300">
                      {recipePreview.expected_overnight_db_pct.toFixed(0)}%
                    </div>
                  </div>
                </div>

                <AthenaCurveChart
                  preview={recipePreview}
                  lightsOn={recipeDraft.lights_on}
                  lightsOff={recipeDraft.lights_off}
                  emergencyFloor={recipeDraft.strategy.emergency_vwc_floor}
                  p1DelayMin={recipeDraft.strategy.p1_delay_min}
                  p3CutoffMin={recipeDraft.strategy.p3_cutoff_min}
                />
              </>
            )}
          </div>
        )}

        {/* ==================== TAB 4: SETUP & SELF-HEAL ==================== */}
        {(creatingNew || tab === "setup") && setupDraft && (
          <div className="space-y-4">
            <datalist id="ha-switches">
              {switchEntities.map((e) => (
                <option key={e.entity_id} value={e.entity_id}>
                  {e.friendly_name} ({e.state})
                </option>
              ))}
            </datalist>
            <datalist id="ha-sensors">
              {sensorEntities.map((e) => (
                <option key={e.entity_id} value={e.entity_id}>
                  {e.friendly_name} ({e.state} {e.unit ?? ""})
                </option>
              ))}
            </datalist>
            <datalist id="ha-binaries">
              {binaryEntities.map((e) => (
                <option key={e.entity_id} value={e.entity_id}>
                  {e.friendly_name} ({e.state})
                </option>
              ))}
            </datalist>
            <datalist id="ha-numbers">
              {numberEntities.map((e) => (
                <option key={e.entity_id} value={e.entity_id}>
                  {e.friendly_name} ({e.state})
                </option>
              ))}
            </datalist>
            <datalist id="ha-notify">
              {notifyServices.map((s) => (
                <option key={s} value={s} />
              ))}
            </datalist>

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div>
                <h2 className="text-base font-bold text-white">
                  {creatingNew ? "Add New Room (90-Second Setup)" : `Setup & Self-Heal — ${setupDraft.name}`}
                </h2>
                <p className="text-xs text-zinc-400">
                  Single JSON document in SQLite. Zero Home Assistant helper entities created.
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  data-agent-confirm="Auto-discover F1 and F2 from Home Assistant"
                  onClick={() =>
                    api
                      .autoImportHa()
                      .then((res) => {
                        setCreatingNew(false);
                        setTab("live");
                        notify("ok", `Auto-imported ${res.imported.join(", ").toUpperCase()}`);
                      })
                      .catch((e) => notify("err", e.message))
                  }
                  className="flex items-center gap-1.5 rounded-lg border border-cyan-500/40 bg-cyan-500/10 px-3 py-2 text-xs font-semibold text-cyan-300 hover:bg-cyan-500/20"
                >
                  <Wand2 className="h-3.5 w-3.5" />
                  1-Click Auto-Import F1 &amp; F2
                </button>
                <button
                  data-agent-confirm={`Save room configuration for ${setupDraft.name}`}
                  onClick={() =>
                    api
                      .saveRoom(setupDraft)
                      .then(() => {
                        notify("ok", `Saved room ${setupDraft.name}`);
                        setCreatingNew(false);
                        setSelectedRoomId(setupDraft.id);
                        setTab("live");
                      })
                      .catch((e) => notify("err", e.message))
                  }
                  className="rounded-lg bg-emerald-500 px-4 py-2 text-xs font-bold text-zinc-950 hover:bg-emerald-400"
                >
                  Save Room
                </button>
              </div>
            </div>

            {/* STEP 1 & 2 */}
            <div className="grid gap-4 md:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <div className="mb-3 text-xs font-bold tracking-wider text-emerald-400 uppercase">
                  1 · Photoperiod &amp; Substrate Physics
                </div>
                <div className="grid grid-cols-2 gap-3 text-xs">
                  <div>
                    <label className="text-zinc-400">Room Name</label>
                    <input
                      value={setupDraft.name}
                      onChange={(e) => setSetupDraft({ ...setupDraft, name: e.target.value })}
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Pump Switch *</label>
                    <input
                      list="ha-switches"
                      value={setupDraft.hardware.pump}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, pump: e.target.value },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Lights On</label>
                    <input
                      type="time"
                      value={setupDraft.lights_on}
                      onChange={(e) => setSetupDraft({ ...setupDraft, lights_on: e.target.value })}
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Lights Off</label>
                    <input
                      type="time"
                      value={setupDraft.lights_off}
                      onChange={(e) => setSetupDraft({ ...setupDraft, lights_off: e.target.value })}
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Media Volume (L / plant)</label>
                    <input
                      type="number"
                      step="0.1"
                      value={setupDraft.media_litres}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          media_litres: parseFloat(e.target.value) || 1,
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Flow / Plant (L/h)</label>
                    <input
                      type="number"
                      step="0.1"
                      value={setupDraft.flow_lph_per_plant}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          flow_lph_per_plant: parseFloat(e.target.value) || 1,
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                </div>
                <label className="mt-3 flex items-center gap-2 text-xs text-zinc-300">
                  <input
                    type="checkbox"
                    checked={setupDraft.shadow}
                    onChange={(e) => setSetupDraft({ ...setupDraft, shadow: e.target.checked })}
                    className="h-4 w-4 accent-amber-400"
                  />
                  Shadow Dry-Run Mode (log decisions without switching relays)
                </label>
              </div>

              {/* AUTONOMOUS SELF-HEALING PLAYBOOKS */}
              <div className="rounded-xl border border-cyan-500/30 bg-zinc-900/60 p-4">
                <div className="mb-3 flex items-center justify-between">
                  <span className="flex items-center gap-1.5 text-xs font-bold tracking-wider text-cyan-300 uppercase">
                    <Sparkles className="h-3.5 w-3.5" />
                    2 · Autonomous Self-Healing Playbooks
                  </span>
                  <input
                    type="checkbox"
                    checked={setupDraft.self_heal.enabled}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: { ...setupDraft.self_heal, enabled: e.target.checked },
                      })
                    }
                    className="h-4 w-4 accent-cyan-400"
                  />
                </div>
                <div className="grid grid-cols-2 gap-2.5 text-xs">
                  <div>
                    <label className="text-zinc-400">Auto-Refill Script / RO Valve</label>
                    <input
                      list="ha-switches"
                      value={setupDraft.self_heal.refill_action ?? ""}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          self_heal: {
                            ...setupDraft.self_heal,
                            refill_action: e.target.value || null,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Backup Feed pH Probe</label>
                    <input
                      list="ha-sensors"
                      value={setupDraft.self_heal.backup_feed_ph ?? ""}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          self_heal: {
                            ...setupDraft.self_heal,
                            backup_feed_ph: e.target.value || null,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Zombie Hold Auto-Clear (min)</label>
                    <input
                      type="number"
                      value={setupDraft.self_heal.zombie_hold_min}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          self_heal: {
                            ...setupDraft.self_heal,
                            zombie_hold_min: parseInt(e.target.value, 10) || 35,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                    />
                  </div>
                  <div>
                    <label className="text-zinc-400">Push Alert Service / Script</label>
                    <input
                      list="ha-notify"
                      value={setupDraft.alerts.notify_service ?? ""}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          alerts: {
                            ...setupDraft.alerts,
                            notify_service: e.target.value || null,
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                    />
                  </div>
                </div>
                <div className="mt-3 space-y-1.5 text-xs text-zinc-300">
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={setupDraft.self_heal.auto_clear_zombie_holds}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          self_heal: {
                            ...setupDraft.self_heal,
                            auto_clear_zombie_holds: e.target.checked,
                          },
                        })
                      }
                      className="h-3.5 w-3.5 accent-cyan-400"
                    />
                    Auto-clear crashed hold booleans after timeout
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="checkbox"
                      checked={setupDraft.self_heal.peer_row_vwc_inference}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          self_heal: {
                            ...setupDraft.self_heal,
                            peer_row_vwc_inference: e.target.checked,
                          },
                        })
                      }
                      className="h-3.5 w-3.5 accent-cyan-400"
                    />
                    Peer-row VWC steering when a single bench probe drops out
                  </label>
                </div>
              </div>
            </div>

            {/* ZONES / ROWS */}
            <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="mb-2.5 flex items-center justify-between">
                <span className="text-xs font-bold tracking-wider text-emerald-400 uppercase">
                  3 · Zone Solenoids &amp; Root-Zone Probes
                </span>
                <button
                  onClick={() => {
                    const nextId =
                      setupDraft.hardware.zones.reduce((m, z) => Math.max(m, z.id), 0) + 1;
                    setSetupDraft({
                      ...setupDraft,
                      hardware: {
                        ...setupDraft.hardware,
                        zones: [
                          ...setupDraft.hardware.zones,
                          {
                            id: nextId,
                            name: `Row ${nextId}`,
                            valve: "",
                            vwc_sensor: "",
                            ec_sensor: "",
                            flow_multiplier: 1.0,
                          },
                        ],
                      },
                    });
                  }}
                  className="flex items-center gap-1 rounded border border-zinc-700 px-2 py-1 text-xs text-zinc-300"
                >
                  <Plus className="h-3 w-3" /> Add Row
                </button>
              </div>
              <div className="space-y-2">
                {setupDraft.hardware.zones.map((z, idx) => (
                  <div
                    key={z.id}
                    className="grid gap-2 rounded-lg border border-zinc-800 bg-zinc-950/70 p-2.5 sm:grid-cols-12"
                  >
                    <input
                      value={z.name}
                      onChange={(e) => {
                        const zones = [...setupDraft.hardware.zones];
                        zones[idx] = { ...z, name: e.target.value };
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, zones },
                        });
                      }}
                      className="rounded border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 text-xs sm:col-span-2"
                    />
                    <input
                      list="ha-switches"
                      placeholder="Valve switch.*"
                      value={z.valve}
                      onChange={(e) => {
                        const zones = [...setupDraft.hardware.zones];
                        zones[idx] = { ...z, valve: e.target.value };
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, zones },
                        });
                      }}
                      className="rounded border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 font-mono text-xs sm:col-span-3"
                    />
                    <input
                      list="ha-sensors"
                      placeholder="VWC sensor.*"
                      value={z.vwc_sensor ?? ""}
                      onChange={(e) => {
                        const zones = [...setupDraft.hardware.zones];
                        zones[idx] = { ...z, vwc_sensor: e.target.value || null };
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, zones },
                        });
                      }}
                      className="rounded border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 font-mono text-xs sm:col-span-3"
                    />
                    <input
                      list="ha-sensors"
                      placeholder="Pore EC sensor.*"
                      value={z.ec_sensor ?? ""}
                      onChange={(e) => {
                        const zones = [...setupDraft.hardware.zones];
                        zones[idx] = { ...z, ec_sensor: e.target.value || null };
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, zones },
                        });
                      }}
                      className="rounded border border-zinc-800 bg-zinc-900 px-2.5 py-1.5 font-mono text-xs sm:col-span-3"
                    />
                    <button
                      disabled={setupDraft.hardware.zones.length <= 1}
                      onClick={() => {
                        const zones = setupDraft.hardware.zones.filter((_, i) => i !== idx);
                        setSetupDraft({
                          ...setupDraft,
                          hardware: { ...setupDraft.hardware, zones },
                        });
                      }}
                      className="flex items-center justify-center rounded border border-zinc-800 text-zinc-500 hover:text-red-400 disabled:opacity-30 sm:col-span-1"
                    >
                      <Trash2 className="h-3.5 w-3.5" />
                    </button>
                  </div>
                ))}
              </div>
            </div>
          </div>
        )}
      </main>
    </div>
  );
}
