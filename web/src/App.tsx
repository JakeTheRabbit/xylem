import { useEffect, useMemo, useState } from "react";
import {
  Activity,
  AlertTriangle,
  CheckCircle2,
  Droplets,
  Flame,
  OctagonAlert,
  Play,
  Plus,
  Power,
  Settings2,
  ShieldAlert,
  Sliders,
  Sparkles,
  Sprout,
  Square,
  Trash2,
} from "lucide-react";
import { api, wsStreamUrl } from "./api";
import { AthenaCurveChart } from "./components/AthenaCurveChart";
import {
  STAGE_PRESETS,
  type CurvePreview,
  type EntityPickerItem,
  type RoomConfig,
  type RoomLiveView,
  type SensorDeadMode,
  type SystemSnapshot,
} from "./types";

type Tab = "live" | "recipe" | "setup";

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
    hard_stops: {
      low_float: null,
      leak_sensors: [],
      hold_switches: [],
    },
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
  };
}

function f2QuickTemplate(): RoomConfig {
  return {
    id: "f2",
    name: "F2",
    enabled: false,
    shadow: true,
    lights_on: "22:00",
    lights_off: "10:00",
    media_litres: 8.3,
    flow_lph_per_plant: 2.4,
    strategy: { ...STAGE_PRESETS.finish.strategy },
    hardware: {
      pump: "switch.veg_main_pump",
      mainline: "switch.espoe_irrigation_relay_2_3",
      max_shot_sec: 900,
      zones: [
        {
          id: 1,
          name: "Row 1",
          valve: "switch.f2_row1",
          vwc_sensor: "sensor.crop_steering_zone_1_vwc",
          ec_sensor: "sensor.crop_steering_zone_1_ec",
          flow_multiplier: 1.0,
        },
        {
          id: 2,
          name: "Row 2",
          valve: "switch.f2_row2",
          vwc_sensor: "sensor.crop_steering_zone_2_vwc",
          ec_sensor: "sensor.crop_steering_zone_2_ec",
          flow_multiplier: 1.0,
        },
        {
          id: 3,
          name: "Row 3",
          valve: "switch.f2_row3",
          vwc_sensor: "sensor.crop_steering_zone_3_vwc",
          ec_sensor: "sensor.crop_steering_zone_3_ec",
          flow_multiplier: 1.0,
        },
      ],
    },
    hard_stops: {
      low_float: { entity: "binary_sensor.veg_tank_empty_switch", trip_state: "off" },
      leak_sensors: [],
      hold_switches: [
        "input_boolean.nutrient_dosing_active",
        "input_boolean.f2_fill_mode",
        "input_boolean.f2_flush_mode",
      ],
    },
    alerts: {
      feed_ec: { entity: "sensor.bluelab_guardian_f2_ec", min: 1.8, max: 3.5 },
      feed_ph: { entity: "sensor.f2_feed_ph", min: 5.6, max: 6.5 },
      tank_level_sensor: "sensor.f2_tank_level",
      sump_power: { entity: "sensor.f2_sump_pump_power", threshold_w: 20, stuck_min: 30 },
      notify_service: "script/crop_steering_push",
    },
    self_heal: {
      enabled: true,
      refill_action: "script/veg_batch_tank_dose_v2_resilient",
      full_float_entity: "binary_sensor.veg_tank_full_float_tank_level_full",
      max_fill_min: 20,
      auto_clear_zombie_holds: true,
      zombie_hold_min: 35,
      backup_feed_ec: "",
      backup_feed_ph: "sensor.bluelab_guardian_f2_ph",
      ph_down_action: "",
      ph_up_action: "",
      mix_wait_min: 5,
      toxic_ph_min: 4.3,
      toxic_ph_max: 7.8,
      peer_row_vwc_inference: true,
      sensor_node_restarts: [],
      pump_power_sensor: "sensor.f1_veg_main_pump_power",
      backup_pump: "",
    },
  };
}

export function App() {
  const [snap, setSnap] = useState<SystemSnapshot | null>(null);
  const [selectedRoomId, setSelectedRoomId] = useState<string>("");
  const [tab, setTab] = useState<Tab>("live");
  const [toast, setToast] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [entities, setEntities] = useState<EntityPickerItem[]>([]);
  const [notifyServices, setNotifyServices] = useState<string[]>([]);

  // Recipe draft state
  const [recipeDraft, setRecipeDraft] = useState<RoomConfig | null>(null);
  const [recipePreview, setRecipePreview] = useState<CurvePreview | null>(null);

  // Setup wizard draft state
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
          const parsed = JSON.parse(ev.data) as SystemSnapshot;
          setSnap(parsed);
        } catch {
          // ignore malformed frame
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

  // Keep selected room valid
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

  // Sync drafts when switching rooms or tabs
  useEffect(() => {
    if (!activeRoom || creatingNew) return;
    setRecipeDraft(structuredClone(activeRoom.config));
    setRecipePreview(activeRoom.preview);
    setSetupDraft(structuredClone(activeRoom.config));
  }, [activeRoom?.config.id, tab, creatingNew]);

  // Live preview curve update as user drags sliders in Recipe tab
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
          Connecting to Xylem…
        </div>
      </div>
    );
  }

  const switchEntities = entities.filter((e) =>
    ["switch", "valve", "input_boolean"].includes(e.domain)
  );
  const sensorEntities = entities.filter((e) => e.domain === "sensor");
  const binaryEntities = entities.filter((e) =>
    ["binary_sensor", "input_boolean", "switch"].includes(e.domain)
  );

  return (
    <div className="min-h-screen bg-zinc-950 text-zinc-100">
      {/* TOP HEADER */}
      <header className="sticky top-0 z-20 border-b border-zinc-800/80 bg-zinc-950/90 backdrop-blur">
        <div className="mx-auto flex max-w-5xl flex-wrap items-center justify-between gap-3 px-4 py-3">
          <div className="flex items-center gap-3">
            <div className="flex h-8 w-8 items-center justify-center rounded-lg bg-emerald-500/15 text-emerald-400 ring-1 ring-emerald-500/30">
              <Sprout className="h-4 w-4" />
            </div>
            <div>
              <div className="flex items-center gap-2">
                <span className="text-sm font-bold tracking-tight">XYLEM</span>
                <span className="rounded bg-zinc-800 px-1.5 py-0.5 font-mono text-[10px] text-zinc-400">
                  v{snap.version}
                </span>
                {snap.global_shadow && (
                  <span className="rounded-full border border-amber-500/40 bg-amber-500/15 px-2 py-0.5 font-mono text-[10px] font-semibold text-amber-300">
                    ADD-ON SHADOW (DRY RUN)
                  </span>
                )}
              </div>
              <div className="text-[11px] text-zinc-400">
                {snap.ha_mode === "demo_simulator"
                  ? "Demo Simulator · Zero HA credentials needed"
                  : snap.ha_connected
                    ? "Home Assistant I/O Bus Connected · 0 Helper Entities"
                    : "Home Assistant Disconnected"}
              </div>
            </div>
          </div>

          {/* Room Switcher Pills */}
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
                      ? "border-emerald-500/60 bg-emerald-500/15 text-emerald-300"
                      : "border-zinc-800 bg-zinc-900/70 text-zinc-300 hover:border-zinc-700"
                  }`}
                >
                  <span
                    className={`h-2 w-2 rounded-full ${
                      r.hard_stop
                        ? "bg-red-500"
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
              onClick={() => {
                setCreatingNew(true);
                setSetupDraft(blankRoomTemplate());
                setTab("setup");
              }}
              className="flex items-center gap-1 rounded-lg border border-dashed border-zinc-700 px-2.5 py-1.5 text-xs font-medium text-zinc-300 hover:border-emerald-500/50 hover:text-emerald-300"
            >
              <Plus className="h-3.5 w-3.5" />
              Add Room
            </button>
          </div>
        </div>

        {/* 3-SCREEN NAVIGATION TABS */}
        {!creatingNew && activeRoom && (
          <div className="mx-auto flex max-w-5xl gap-1 px-4 pb-2">
            {(
              [
                { id: "live", label: "1. Live Room", icon: Activity },
                { id: "recipe", label: "2. Irrigation Recipe", icon: Sliders },
                { id: "setup", label: "3. 90-Second Setup", icon: Settings2 },
              ] as const
            ).map((item) => {
              const Icon = item.icon;
              const active = tab === item.id;
              return (
                <button
                  key={item.id}
                  onClick={() => setTab(item.id)}
                  className={`flex items-center gap-1.5 rounded-lg px-3 py-1.5 text-xs font-semibold transition ${
                    active
                      ? "bg-zinc-800 text-white"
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

      {/* MAIN CONTENT */}
      <main className="mx-auto max-w-5xl space-y-4 px-4 py-5">
        {/* ==================== SCREEN 1: LIVE ROOM ==================== */}
        {!creatingNew && tab === "live" && activeRoom && (
          <div className="space-y-4">
            {/* ROOM HERO CONTROL BAR */}
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="space-y-1">
                <div className="flex flex-wrap items-center gap-2">
                  <h1 className="text-lg font-bold">{activeRoom.config.name}</h1>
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
                  {activeRoom.effective_shadow && (
                    <span className="rounded-full border border-amber-500/40 bg-amber-500/10 px-2.5 py-0.5 font-mono text-[11px] text-amber-300">
                      SHADOW (NO RELAY WRITES)
                    </span>
                  )}
                </div>

                {/* Live Feed / Tank Telemetry Chips */}
                <div className="flex flex-wrap items-center gap-3 text-xs text-zinc-400">
                  <span>
                    Lights:{" "}
                    <strong className="font-mono text-zinc-200">
                      {activeRoom.config.lights_on} → {activeRoom.config.lights_off}
                    </strong>
                  </span>
                  {activeRoom.tank_level_pct != null && (
                    <span>
                      Tank:{" "}
                      <strong className="font-mono text-zinc-200">
                        {activeRoom.tank_level_pct.toFixed(0)}%
                      </strong>
                    </span>
                  )}
                  {activeRoom.feed_ec != null && (
                    <span>
                      Feed EC:{" "}
                      <strong className="font-mono text-zinc-200">
                        {activeRoom.feed_ec.toFixed(2)} mS
                      </strong>
                      {activeRoom.feed_ec_failover && (
                        <span className="ml-1 rounded bg-cyan-500/20 px-1 py-0.5 font-mono text-[10px] text-cyan-300">
                          BACKUP
                        </span>
                      )}
                    </span>
                  )}
                  {activeRoom.feed_ph != null && (
                    <span>
                      Feed pH:{" "}
                      <strong className="font-mono text-zinc-200">
                        {activeRoom.feed_ph.toFixed(2)}
                      </strong>
                      {activeRoom.feed_ph_failover && (
                        <span className="ml-1 rounded bg-cyan-500/20 px-1 py-0.5 font-mono text-[10px] text-cyan-300">
                          BACKUP
                        </span>
                      )}
                    </span>
                  )}
                </div>
              </div>

              {/* Master Switch + Emergency Stop */}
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
                  {activeRoom.config.enabled ? "MASTER ON" : "MASTER OFF"}
                </button>
              </div>
            </div>

            {/* HARD STOP BANNER (ONLY ONE OF THE 3 PHYSICAL STOPS) */}
            {activeRoom.hard_stop && (
              <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-red-500/60 bg-red-950/40 p-3.5 text-sm text-red-200">
                <div className="flex items-center gap-2.5">
                  <OctagonAlert className="h-5 w-5 shrink-0 text-red-400" />
                  <div>
                    <strong className="font-semibold">Hard Stop Active: </strong>
                    {activeRoom.hard_stop.kind === "master_off" &&
                      "Room Master Switch is OFF. No automatic shots will fire."}
                    {activeRoom.hard_stop.kind === "manual_hold" &&
                      `Paused by hold switch (${activeRoom.hard_stop.entity}). Resumes automatically when switch turns off.`}
                    {activeRoom.hard_stop.kind === "hardware_fault" &&
                      activeRoom.hard_stop.reason}
                  </div>
                </div>
                {activeRoom.hard_stop.kind === "hardware_fault" &&
                  activeRoom.hard_stop.latched && (
                    <button
                      data-agent-confirm="Clear latched hardware fault after inspecting valve/leak"
                      onClick={() =>
                        api
                          .clearFault(activeRoom.config.id)
                          .then(() => notify("ok", "Cleared latched hardware fault"))
                          .catch((e) => notify("err", e.message))
                      }
                      className="rounded-lg border border-red-400/50 bg-red-500/20 px-3 py-1.5 text-xs font-bold text-red-100 hover:bg-red-500/30"
                    >
                      Clear Latched Fault
                    </button>
                  )}
              </div>
            )}

            {/* ACTIVE SELF-HEALING REMEDIATION BANNER */}
            {activeRoom.active_remedy && (
              <div className="flex items-center gap-2.5 rounded-xl border border-cyan-500/50 bg-cyan-950/30 p-3.5 text-xs text-cyan-100">
                <Sparkles className="h-4 w-4 shrink-0 text-cyan-400" />
                <div>
                  <strong className="font-semibold text-cyan-300">Autonomous Self-Heal Active: </strong>
                  {activeRoom.active_remedy}
                </div>
              </div>
            )}

            {/* ACTIVE SHOT LIVE PROGRESS BAR */}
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

            {/* NON-BLOCKING ALERTS BANNER (NEVER STOPS WATERING!) */}
            {activeRoom.alerts.length > 0 && (
              <div className="space-y-1.5 rounded-xl border border-amber-500/40 bg-amber-950/25 p-3.5">
                <div className="flex items-center gap-2 text-xs font-bold tracking-wide text-amber-300 uppercase">
                  <ShieldAlert className="h-4 w-4" />
                  Non-Blocking Alerts — Watering Continues Uninterrupted
                </div>
                {activeRoom.alerts.map((a) => (
                  <div key={a.key} className="text-xs text-amber-100/90">
                    • <span className="font-mono text-[11px] text-amber-300">[{a.code}]</span>{" "}
                    {a.message}
                  </div>
                ))}
              </div>
            )}

            {/* 1-CLICK QUICK STAGE SWITCHER */}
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
                        ? "border-emerald-500/70 bg-emerald-500/10"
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
                        <h3 className="text-sm font-bold">{z.name}</h3>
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
                        <div className="mt-0.5 font-mono text-lg font-bold tabular-nums">
                          {z.vwc != null ? `${z.vwc.toFixed(1)}%` : "Timed"}
                        </div>
                      </div>
                      <div className="rounded-lg bg-zinc-950/80 p-2.5">
                        <div className="text-[10px] text-zinc-400 uppercase">Pore EC</div>
                        <div className="mt-0.5 font-mono text-lg font-bold tabular-nums">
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
                          <strong className="font-mono text-zinc-200">
                            {z.runtime.overnight_dryback_pct.toFixed(1)}%
                          </strong>
                        </span>
                      )}
                    </div>

                    <div className="mt-2 rounded-lg border border-zinc-800/80 bg-zinc-950/50 px-2.5 py-1.5 text-xs text-zinc-300">
                      {z.eval?.status_line ?? "Ready"}
                    </div>
                  </div>

                  <div className="mt-3 flex gap-2">
                    <button
                      data-agent-confirm={`Fire full manual shot (${Math.round(z.p1_shot_sec)}s) on ${z.name}`}
                      onClick={() => {
                        if (
                          !window.confirm(
                            `Fire ${Math.round(z.p1_shot_ml)} mL (${Math.round(
                              z.p1_shot_sec
                            )}s) shot on ${z.name}?`
                          )
                        )
                          return;
                        api
                          .fireManualShot(activeRoom.config.id, z.id)
                          .then(() => notify("ok", `Started shot on ${z.name}`))
                          .catch((e) => notify("err", e.message));
                      }}
                      className="flex flex-1 items-center justify-center gap-1.5 rounded-lg border border-zinc-700 bg-zinc-800 py-1.5 text-xs font-semibold text-zinc-100 hover:border-emerald-500/60 hover:bg-zinc-750"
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

            {/* RECENT SHOTS & EVENTS LEDGER */}
            <div className="grid gap-3 md:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/50 p-4">
                <h3 className="mb-2.5 text-xs font-bold tracking-wider text-zinc-400 uppercase">
                  Recent Shots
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
                  Event &amp; Alert Log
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
                          <span className="text-zinc-300">{ev.message}</span>
                        </div>
                        {!ev.acked && ev.severity !== "info" && (
                          <button
                            onClick={() => api.ackEvent(ev.id)}
                            className="shrink-0 rounded border border-zinc-700 px-1.5 py-0.5 text-[10px] text-zinc-400 hover:text-white"
                          >
                            Ack
                          </button>
                        )}
                      </div>
                    ))}
                  </div>
                )}
              </div>
            </div>
          </div>
        )}

        {/* ==================== SCREEN 2: IRRIGATION RECIPE ==================== */}
        {!creatingNew && tab === "recipe" && recipeDraft && (
          <div className="space-y-4">
            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div>
                <h2 className="text-base font-bold">
                  P1 / P2 / P3 Recipe — {recipeDraft.name}
                </h2>
                <p className="text-xs text-zinc-400">
                  Tap a preset stage or drag any slider. Saving applies immediately and never disarms
                  the room.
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

            {/* 4 STAGE CARDS */}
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

            {/* 6 CORE SLIDERS + FALLBACK */}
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
                <div key={s.label} className="rounded-lg border border-zinc-800/90 bg-zinc-950/70 p-3">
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
                <div className="text-xs text-zinc-400">If VWC Sensor Drops Offline</div>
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
                  <option value="timed_p1">Run Timed P1 Ramp + Alert Phone (Safe Default)</option>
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

            {/* LIVE CALCULATED PHYSICS & 24H PREVIEW */}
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

        {/* ==================== SCREEN 3: 90-SECOND ROOM SETUP ==================== */}
        {(creatingNew || tab === "setup") && setupDraft && (
          <div className="space-y-4">
            {/* Autocomplete datalists */}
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
            <datalist id="ha-notify">
              {notifyServices.map((s) => (
                <option key={s} value={s} />
              ))}
            </datalist>

            <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div>
                <h2 className="text-base font-bold">
                  {creatingNew ? "Add New Room (90-Second Setup)" : `Setup — ${setupDraft.name}`}
                </h2>
                <p className="text-xs text-zinc-400">
                  One clean config document in SQLite. Zero Home Assistant helper entities created.
                </p>
              </div>
              <div className="flex flex-wrap items-center gap-2">
                {creatingNew && (
                  <button
                    onClick={() => setSetupDraft(f2QuickTemplate())}
                    className="flex items-center gap-1 rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs font-semibold text-amber-300 hover:bg-amber-500/20"
                  >
                    <Flame className="h-3.5 w-3.5" />
                    Pre-fill F2 Entities
                  </button>
                )}
                {creatingNew && snap.rooms.length > 0 && (
                  <button
                    onClick={() => {
                      setCreatingNew(false);
                      setTab("live");
                    }}
                    className="rounded-lg border border-zinc-700 px-3 py-2 text-xs text-zinc-300"
                  >
                    Cancel
                  </button>
                )}
                <button
                  data-agent-confirm={`Save room hardware setup for ${setupDraft.name}`}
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

            {/* STEP 1: PHOTOPERIOD */}
            <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="mb-3 text-xs font-bold tracking-wider text-emerald-400 uppercase">
                Step 1 · Identity &amp; Photoperiod
              </div>
              <div className="grid gap-3 sm:grid-cols-4">
                <div>
                  <label className="text-xs text-zinc-400">Room ID</label>
                  <input
                    disabled={!creatingNew}
                    value={setupDraft.id}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        id: e.target.value.toLowerCase().replace(/[^a-z0-9_-]/g, ""),
                      })
                    }
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs disabled:opacity-50"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Room Name</label>
                  <input
                    value={setupDraft.name}
                    onChange={(e) => setSetupDraft({ ...setupDraft, name: e.target.value })}
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 text-xs"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Lights On (24h)</label>
                  <input
                    type="time"
                    value={setupDraft.lights_on}
                    onChange={(e) => setSetupDraft({ ...setupDraft, lights_on: e.target.value })}
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Lights Off (24h)</label>
                  <input
                    type="time"
                    value={setupDraft.lights_off}
                    onChange={(e) => setSetupDraft({ ...setupDraft, lights_off: e.target.value })}
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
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
                Room Shadow Mode (simulate &amp; chart decisions without switching Home Assistant
                relays)
              </label>
            </div>

            {/* STEP 2: PLUMBING & MEDIA */}
            <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
              <div className="mb-3 text-xs font-bold tracking-wider text-emerald-400 uppercase">
                Step 2 · Pump, Zone Valves &amp; Substrate Physics
              </div>
              <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-5">
                <div className="sm:col-span-2">
                  <label className="text-xs text-zinc-400">Pump Switch Entity *</label>
                  <input
                    list="ha-switches"
                    placeholder="switch.veg_main_pump"
                    value={setupDraft.hardware.pump}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        hardware: { ...setupDraft.hardware, pump: e.target.value },
                      })
                    }
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Mainline Valve (Optional)</label>
                  <input
                    list="ha-switches"
                    placeholder="switch.mainline"
                    value={setupDraft.hardware.mainline ?? ""}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        hardware: {
                          ...setupDraft.hardware,
                          mainline: e.target.value || null,
                        },
                      })
                    }
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Media Volume (L / plant)</label>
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
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
                  />
                </div>
                <div>
                  <label className="text-xs text-zinc-400">Flow / Plant (L/h)</label>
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
                    className="mt-1 w-full rounded-lg border border-zinc-700 bg-zinc-950 px-3 py-1.5 font-mono text-xs"
                  />
                </div>
              </div>

              {/* ZONE ROWS */}
              <div className="mt-4 space-y-2">
                <div className="flex items-center justify-between">
                  <span className="text-xs font-semibold text-zinc-300">Zones / Rows</span>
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
                    className="flex items-center gap-1 rounded border border-zinc-700 px-2 py-1 text-xs text-zinc-300 hover:border-emerald-500/50"
                  >
                    <Plus className="h-3 w-3" /> Add Row
                  </button>
                </div>

                {setupDraft.hardware.zones.map((z, idx) => (
                  <div
                    key={z.id}
                    className="grid gap-2 rounded-lg border border-zinc-800 bg-zinc-950/70 p-2.5 sm:grid-cols-12"
                  >
                    <input
                      placeholder="Row Name"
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
                      placeholder="Valve switch.* (required)"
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
                      placeholder="VWC sensor.* (optional)"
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
                      placeholder="Pore EC sensor.* (optional)"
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

            {/* STEP 3: HARD STOPS VS NON-BLOCKING ALERTS */}
            <div className="grid gap-4 md:grid-cols-2">
              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <div className="mb-1 text-xs font-bold tracking-wider text-red-400 uppercase">
                  Step 3A · Physical Hard Stops (Optional)
                </div>
                <p className="mb-3 text-[11px] text-zinc-400">
                  Only physical flood / dry-pump / refill interlocks belong here.
                </p>

                <div className="space-y-3 text-xs">
                  <div className="grid grid-cols-3 gap-2">
                    <div className="col-span-2">
                      <label className="text-zinc-400">Low Tank Float Entity</label>
                      <input
                        list="ha-binaries"
                        placeholder="binary_sensor.veg_tank_empty_switch"
                        value={setupDraft.hard_stops.low_float?.entity ?? ""}
                        onChange={(e) => {
                          const v = e.target.value;
                          setSetupDraft({
                            ...setupDraft,
                            hard_stops: {
                              ...setupDraft.hard_stops,
                              low_float: v
                                ? {
                                    entity: v,
                                    trip_state: setupDraft.hard_stops.low_float?.trip_state ?? "off",
                                  }
                                : null,
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Empty State</label>
                      <select
                        value={setupDraft.hard_stops.low_float?.trip_state ?? "off"}
                        onChange={(e) => {
                          if (!setupDraft.hard_stops.low_float) return;
                          setSetupDraft({
                            ...setupDraft,
                            hard_stops: {
                              ...setupDraft.hard_stops,
                              low_float: {
                                ...setupDraft.hard_stops.low_float,
                                trip_state: e.target.value,
                              },
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                      >
                        <option value="off">off = Empty</option>
                        <option value="on">on = Empty</option>
                      </select>
                    </div>
                  </div>

                  <div>
                    <label className="text-zinc-400">
                      Manual Hold Switches (comma-separated, pause while ON)
                    </label>
                    <input
                      placeholder="input_boolean.nutrient_dosing_active, input_boolean.f2_fill_mode"
                      value={setupDraft.hard_stops.hold_switches.join(", ")}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          hard_stops: {
                            ...setupDraft.hard_stops,
                            hold_switches: e.target.value
                              .split(",")
                              .map((s) => s.trim())
                              .filter(Boolean),
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>

                  <div>
                    <label className="text-zinc-400">Leak Binary Sensors (comma-separated)</label>
                    <input
                      placeholder="binary_sensor.f2_leak"
                      value={setupDraft.hard_stops.leak_sensors.join(", ")}
                      onChange={(e) =>
                        setSetupDraft({
                          ...setupDraft,
                          hard_stops: {
                            ...setupDraft.hard_stops,
                            leak_sensors: e.target.value
                              .split(",")
                              .map((s) => s.trim())
                              .filter(Boolean),
                          },
                        })
                      }
                      className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                    />
                  </div>
                </div>
              </div>

              <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
                <div className="mb-1 text-xs font-bold tracking-wider text-amber-300 uppercase">
                  Step 3B · Non-Blocking Phone Alerts (Never Stop Watering)
                </div>
                <p className="mb-3 text-[11px] text-zinc-400">
                  Pages your phone if EC, pH, or sump drifts — plants still get watered.
                </p>

                <div className="space-y-3 text-xs">
                  <div className="grid grid-cols-4 gap-2">
                    <div className="col-span-2">
                      <label className="text-zinc-400">Feed EC Sensor</label>
                      <input
                        list="ha-sensors"
                        placeholder="sensor.bluelab_guardian_f2_ec"
                        value={setupDraft.alerts.feed_ec?.entity ?? ""}
                        onChange={(e) => {
                          const v = e.target.value;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ec: v
                                ? {
                                    entity: v,
                                    min: setupDraft.alerts.feed_ec?.min ?? 1.8,
                                    max: setupDraft.alerts.feed_ec?.max ?? 3.5,
                                  }
                                : null,
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Min EC</label>
                      <input
                        type="number"
                        step="0.1"
                        value={setupDraft.alerts.feed_ec?.min ?? 1.8}
                        onChange={(e) => {
                          if (!setupDraft.alerts.feed_ec) return;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ec: {
                                ...setupDraft.alerts.feed_ec,
                                min: parseFloat(e.target.value) || 0,
                              },
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Max EC</label>
                      <input
                        type="number"
                        step="0.1"
                        value={setupDraft.alerts.feed_ec?.max ?? 3.5}
                        onChange={(e) => {
                          if (!setupDraft.alerts.feed_ec) return;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ec: {
                                ...setupDraft.alerts.feed_ec,
                                max: parseFloat(e.target.value) || 5,
                              },
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                      />
                    </div>
                  </div>

                  <div className="grid grid-cols-4 gap-2">
                    <div className="col-span-2">
                      <label className="text-zinc-400">Feed pH Sensor</label>
                      <input
                        list="ha-sensors"
                        placeholder="sensor.f2_feed_ph"
                        value={setupDraft.alerts.feed_ph?.entity ?? ""}
                        onChange={(e) => {
                          const v = e.target.value;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ph: v
                                ? {
                                    entity: v,
                                    min: setupDraft.alerts.feed_ph?.min ?? 5.6,
                                    max: setupDraft.alerts.feed_ph?.max ?? 6.5,
                                  }
                                : null,
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Min pH</label>
                      <input
                        type="number"
                        step="0.1"
                        value={setupDraft.alerts.feed_ph?.min ?? 5.6}
                        onChange={(e) => {
                          if (!setupDraft.alerts.feed_ph) return;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ph: {
                                ...setupDraft.alerts.feed_ph,
                                min: parseFloat(e.target.value) || 5,
                              },
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Max pH</label>
                      <input
                        type="number"
                        step="0.1"
                        value={setupDraft.alerts.feed_ph?.max ?? 6.5}
                        onChange={(e) => {
                          if (!setupDraft.alerts.feed_ph) return;
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              feed_ph: {
                                ...setupDraft.alerts.feed_ph,
                                max: parseFloat(e.target.value) || 7,
                              },
                            },
                          });
                        }}
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono"
                      />
                    </div>
                  </div>

                  <div className="grid grid-cols-2 gap-2">
                    <div>
                      <label className="text-zinc-400">Tank Display % Sensor</label>
                      <input
                        list="ha-sensors"
                        placeholder="sensor.f2_tank_level"
                        value={setupDraft.alerts.tank_level_sensor ?? ""}
                        onChange={(e) =>
                          setSetupDraft({
                            ...setupDraft,
                            alerts: {
                              ...setupDraft.alerts,
                              tank_level_sensor: e.target.value || null,
                            },
                          })
                        }
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                      />
                    </div>
                    <div>
                      <label className="text-zinc-400">Push Service / Script</label>
                      <input
                        list="ha-notify"
                        placeholder="script/crop_steering_push"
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
                        className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                      />
                    </div>
                  </div>
                </div>
              </div>
            </div>

            {/* STEP 4: AUTONOMOUS SELF-HEALING PLAYBOOKS */}
            <div className="rounded-xl border border-cyan-500/30 bg-zinc-900/60 p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <div className="flex items-center gap-1.5 text-xs font-bold tracking-wider text-cyan-300 uppercase">
                    <Sparkles className="h-3.5 w-3.5" />
                    Step 4 · Autonomous Self-Healing Playbooks (Fix Blockers Automatically)
                  </div>
                  <p className="mt-0.5 text-[11px] text-zinc-400">
                    Instead of halting on an empty tank, zombie hold, drifted probe, or dead VWC
                    sensor, Xylem executes bounded recovery playbooks so plants never starve.
                  </p>
                </div>
                <label className="flex items-center gap-2 text-xs font-semibold text-cyan-200">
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
                  Self-Heal Enabled
                </label>
              </div>

              <div className="mt-3 grid gap-3 text-xs sm:grid-cols-2 lg:grid-cols-4">
                <div>
                  <label className="text-zinc-400">Auto-Refill Script / Fill Valve</label>
                  <input
                    list="ha-switches"
                    placeholder="script/veg_batch_tank_dose_v2_resilient"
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
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">Max Auto-Fill Timeout (min)</label>
                  <input
                    type="number"
                    value={setupDraft.self_heal.max_fill_min}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: {
                          ...setupDraft.self_heal,
                          max_fill_min: parseInt(e.target.value, 10) || 20,
                        },
                      })
                    }
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">Backup Feed pH Probe</label>
                  <input
                    list="ha-sensors"
                    placeholder="sensor.bluelab_guardian_f2_ph"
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
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">pH Down Action (Optional, max 2x)</label>
                  <input
                    placeholder="script/dose_ph_down"
                    value={setupDraft.self_heal.ph_down_action ?? ""}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: {
                          ...setupDraft.self_heal,
                          ph_down_action: e.target.value || null,
                        },
                      })
                    }
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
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
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">Pump Power Watts Sensor</label>
                  <input
                    list="ha-sensors"
                    placeholder="sensor.f1_veg_main_pump_power"
                    value={setupDraft.self_heal.pump_power_sensor ?? ""}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: {
                          ...setupDraft.self_heal,
                          pump_power_sensor: e.target.value || null,
                        },
                      })
                    }
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">Backup Pump Switch (Optional)</label>
                  <input
                    list="ha-switches"
                    placeholder="switch.backup_pump"
                    value={setupDraft.self_heal.backup_pump ?? ""}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: {
                          ...setupDraft.self_heal,
                          backup_pump: e.target.value || null,
                        },
                      })
                    }
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
                <div>
                  <label className="text-zinc-400">ESPHome Restart Entities</label>
                  <input
                    placeholder="switch.f2_sdi12_restart"
                    value={setupDraft.self_heal.sensor_node_restarts.join(", ")}
                    onChange={(e) =>
                      setSetupDraft({
                        ...setupDraft,
                        self_heal: {
                          ...setupDraft.self_heal,
                          sensor_node_restarts: e.target.value
                            .split(",")
                            .map((s) => s.trim())
                            .filter(Boolean),
                        },
                      })
                    }
                    className="mt-1 w-full rounded border border-zinc-700 bg-zinc-950 px-2.5 py-1.5 font-mono"
                  />
                </div>
              </div>

              <div className="mt-3 flex flex-wrap gap-4 text-xs text-zinc-300">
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
                    className="h-4 w-4 accent-cyan-400"
                  />
                  Auto-clear zombie hold switches stuck ON past timeout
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
                    className="h-4 w-4 accent-cyan-400"
                  />
                  Steer a row with an offline VWC probe from healthy sibling rows
                </label>
              </div>
            </div>

            {!creatingNew && (
              <div className="flex justify-end">
                <button
                  data-agent-confirm={`Delete room ${setupDraft.name} from Xylem`}
                  onClick={() => {
                    if (!window.confirm(`Delete room '${setupDraft.name}'?`)) return;
                    api
                      .deleteRoom(setupDraft.id)
                      .then(() => {
                        notify("ok", `Deleted room ${setupDraft.name}`);
                        setTab("live");
                      })
                      .catch((e) => notify("err", e.message));
                  }}
                  className="flex items-center gap-1.5 rounded-lg border border-red-500/40 px-3 py-1.5 text-xs text-red-400 hover:bg-red-500/10"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                  Delete Room
                </button>
              </div>
            )}
          </div>
        )}
      </main>
    </div>
  );
}
