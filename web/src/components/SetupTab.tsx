import { useEffect, useState } from "react";
import { Plus, Save, Trash2, Wand2 } from "lucide-react";
import { api } from "../api";
import { AthenaCurveChart } from "./AthenaCurveChart";
import {
  STAGE_PRESETS,
  type CurvePreview,
  type EntityPickerItem,
  type PumpRole,
  type RoomConfig,
  type SensorDeadMode,
} from "../types";

interface Props {
  initialRoom: RoomConfig;
  entities: EntityPickerItem[];
  notifyServices: string[];
  onSaved: (roomId: string) => Promise<void>;
  onDeleted: () => Promise<void>;
  onAutoImported: (importedIds: string[]) => Promise<void>;
}

const PUMP_ROLE_OPTIONS: { value: PumpRole; label: string }[] = [
  { value: "balance_ph_up", label: "Balance (pH Up)" },
  { value: "ph_down", label: "pH Down (Acid)" },
  { value: "core", label: "Core" },
  { value: "bloom", label: "Bloom" },
  { value: "grow", label: "Grow" },
  { value: "fade", label: "Fade" },
  { value: "cleanse", label: "Cleanse" },
];

export function SetupTab({
  initialRoom,
  entities,
  notifyServices,
  onSaved,
  onDeleted,
  onAutoImported,
}: Props) {
  const [draft, setDraft] = useState<RoomConfig>(() => structuredClone(initialRoom));
  const [preview, setPreview] = useState<CurvePreview | null>(null);
  const [saving, setSaving] = useState(false);
  const [importing, setImporting] = useState(false);
  const [msg, setMsg] = useState<{ kind: "ok" | "err"; text: string } | null>(null);

  useEffect(() => {
    setDraft(structuredClone(initialRoom));
  }, [initialRoom.id]);

  useEffect(() => {
    const t = setTimeout(() => {
      void api.previewCurve(draft).then(setPreview).catch(() => {});
    }, 120);
    return () => clearTimeout(t);
  }, [draft]);

  function updateStrategy<K extends keyof RoomConfig["strategy"]>(
    key: K,
    value: RoomConfig["strategy"][K]
  ) {
    setDraft((prev) => ({
      ...prev,
      strategy: {
        ...prev.strategy,
        stage: key === "stage" ? (value as RoomConfig["strategy"]["stage"]) : "custom",
        [key]: value,
      },
    }));
  }

  async function handleSave() {
    setSaving(true);
    setMsg(null);
    try {
      await api.saveRoom(draft);
      setMsg({ kind: "ok", text: `Saved ${draft.name} (${draft.id}).` });
      await onSaved(draft.id);
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Save failed" });
    } finally {
      setSaving(false);
    }
  }

  async function handleDelete() {
    setSaving(true);
    setMsg(null);
    try {
      await api.deleteRoom(draft.id);
      await onDeleted();
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Delete failed" });
    } finally {
      setSaving(false);
    }
  }

  async function handleAutoImport() {
    setImporting(true);
    setMsg(null);
    try {
      const res = await api.autoImportHa();
      setMsg({
        kind: "ok",
        text:
          res.imported.length > 0
            ? `Auto-imported ${res.imported.join(", ").toUpperCase()} in Shadow + Observe mode.`
            : "No known F1/F2 entities detected in Home Assistant states.",
      });
      await onAutoImported(res.imported);
    } catch (e) {
      setMsg({ kind: "err", text: e instanceof Error ? e.message : "Auto-import failed" });
    } finally {
      setImporting(false);
    }
  }

  const allSwitches = entities.filter((e) =>
    ["switch", "valve", "input_boolean"].includes(e.domain)
  );
  const allSensors = entities.filter((e) => e.domain === "sensor");
  const allBinSensors = entities.filter((e) => e.domain === "binary_sensor");

  return (
    <div className="space-y-4">
      <datalist id="xylem-switches">
        {allSwitches.map((e) => (
          <option key={e.entity_id} value={e.entity_id}>
            {e.friendly_name}
          </option>
        ))}
      </datalist>
      <datalist id="xylem-sensors">
        {allSensors.map((e) => (
          <option key={e.entity_id} value={e.entity_id}>
            {e.friendly_name}
          </option>
        ))}
      </datalist>
      <datalist id="xylem-bins">
        {allBinSensors.map((e) => (
          <option key={e.entity_id} value={e.entity_id}>
            {e.friendly_name}
          </option>
        ))}
      </datalist>
      <datalist id="xylem-all">
        {entities.map((e) => (
          <option key={e.entity_id} value={e.entity_id}>
            {e.friendly_name}
          </option>
        ))}
      </datalist>
      <datalist id="xylem-notify">
        {notifyServices.map((s) => (
          <option key={s} value={s} />
        ))}
      </datalist>

      {/* Top Action Bar */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-zinc-800 bg-zinc-900/70 px-4 py-3">
        <div>
          <h2 className="text-sm font-semibold text-zinc-100">Athena Curve & Room Setup</h2>
          <p className="text-xs text-zinc-400">
            4 stage presets, 6 sliders, zero Home Assistant helper entities.
          </p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button
            data-agent-confirm="Auto-import F1 & F2 rooms from Home Assistant (starts in shadow + observe mode)"
            onClick={handleAutoImport}
            disabled={importing}
            className="inline-flex items-center gap-1.5 rounded-lg border border-cyan-500/40 bg-cyan-500/15 px-3 py-1.5 text-xs font-semibold text-cyan-200 transition hover:bg-cyan-500/25 disabled:opacity-50"
          >
            <Wand2 className="h-3.5 w-3.5" />
            {importing ? "Scanning HA…" : "1-Click HA Auto-Import (F1 & F2)"}
          </button>
          <button
            data-agent-confirm={`Delete room ${draft.name} (${draft.id}) from Xylem`}
            onClick={handleDelete}
            disabled={saving}
            className="inline-flex items-center gap-1.5 rounded-lg border border-rose-500/40 bg-rose-500/10 px-3 py-1.5 text-xs font-medium text-rose-300 transition hover:bg-rose-500/20 disabled:opacity-50"
          >
            <Trash2 className="h-3.5 w-3.5" />
            Delete
          </button>
          <button
            data-agent-confirm={`Save room configuration for ${draft.name} (${draft.id})`}
            onClick={handleSave}
            disabled={saving}
            className="inline-flex items-center gap-1.5 rounded-lg bg-emerald-600 px-3.5 py-1.5 text-xs font-semibold text-white transition hover:bg-emerald-500 disabled:opacity-50"
          >
            <Save className="h-3.5 w-3.5" />
            {saving ? "Saving…" : "Save Room"}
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

      {/* 4 Athena Stage Presets */}
      <div className="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
        {(Object.keys(STAGE_PRESETS) as Array<keyof typeof STAGE_PRESETS>).map((key) => {
          const p = STAGE_PRESETS[key];
          const active = draft.strategy.stage === key;
          return (
            <button
              key={key}
              onClick={() => setDraft((prev) => ({ ...prev, strategy: { ...p.strategy } }))}
              className={`rounded-xl border p-3.5 text-left transition ${
                active
                  ? "border-emerald-500/70 bg-emerald-500/10"
                  : "border-zinc-800 bg-zinc-900/60 hover:border-zinc-700"
              }`}
            >
              <div className="flex items-center justify-between gap-2">
                <span className="text-sm font-semibold text-zinc-100">{p.title}</span>
                <span
                  className={`rounded-full px-2 py-0.5 text-[10px] font-semibold uppercase ${
                    p.steering === "Generative"
                      ? "bg-amber-500/15 text-amber-300"
                      : "bg-emerald-500/15 text-emerald-300"
                  }`}
                >
                  {p.steering}
                </span>
              </div>
              <p className="mt-1 text-xs text-zinc-400">{p.subtitle}</p>
              <div className="mt-2 font-mono text-[11px] text-zinc-300">
                DB {p.targetDb} · Runoff {p.runoff}
              </div>
            </button>
          );
        })}
      </div>

      {/* Live 24h Curve + 6 Sliders */}
      <div className="grid gap-4 lg:grid-cols-12">
        <div className="space-y-3 rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 lg:col-span-5">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
            6 Athena Steering Sliders
          </h3>
          <SliderRow
            label="P1 Delay after Lights-On"
            value={draft.strategy.p1_delay_min}
            min={0}
            max={240}
            step={15}
            suffix="min"
            onChange={(v) => updateStrategy("p1_delay_min", v)}
          />
          <SliderRow
            label="P1 Shot Size"
            value={draft.strategy.p1_shot_pct}
            min={1}
            max={8}
            step={0.5}
            suffix="%"
            onChange={(v) => updateStrategy("p1_shot_pct", v)}
          />
          <SliderRow
            label="P1 Interval"
            value={draft.strategy.p1_interval_min}
            min={10}
            max={60}
            step={5}
            suffix="min"
            onChange={(v) => updateStrategy("p1_interval_min", v)}
          />
          <SliderRow
            label="P1 Max Shots"
            value={draft.strategy.p1_max_shots}
            min={1}
            max={16}
            step={1}
            suffix="shots"
            onChange={(v) => updateStrategy("p1_max_shots", v)}
          />
          <SliderRow
            label="P2 Dryback Trigger (0 = Gen)"
            value={draft.strategy.p2_trigger_db_pct}
            min={0}
            max={10}
            step={0.5}
            suffix="%"
            onChange={(v) => updateStrategy("p2_trigger_db_pct", v)}
          />
          <SliderRow
            label="P3 Cutoff before Lights-Off"
            value={draft.strategy.p3_cutoff_min}
            min={60}
            max={420}
            step={15}
            suffix="min"
            onChange={(v) => updateStrategy("p3_cutoff_min", v)}
          />
          <div className="grid grid-cols-2 gap-2.5 border-t border-zinc-800/80 pt-3">
            <label className="space-y-1 text-xs">
              <span className="text-zinc-400">Rescue VWC Floor %</span>
              <input
                type="number"
                step={1}
                min={0}
                max={50}
                value={draft.strategy.emergency_vwc_floor}
                onChange={(e) =>
                  updateStrategy("emergency_vwc_floor", Number(e.target.value) || 0)
                }
                className="w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 font-mono text-xs text-zinc-100"
              />
            </label>
            <label className="space-y-1 text-xs">
              <span className="text-zinc-400">If VWC Probe Dies</span>
              <select
                value={draft.strategy.sensor_dead_mode}
                onChange={(e) =>
                  updateStrategy("sensor_dead_mode", e.target.value as SensorDeadMode)
                }
                className="w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1 text-xs text-zinc-100"
              >
                <option value="timed_p1">Timed P1</option>
                <option value="timed_p1_and_p2">Timed P1 + P2</option>
                <option value="hold_alert">Hold & Alert</option>
              </select>
            </label>
          </div>
        </div>

        <div className="space-y-3 lg:col-span-7">
          {preview && (
            <AthenaCurveChart
              preview={preview}
              lightsOn={draft.lights_on}
              lightsOff={draft.lights_off}
              emergencyFloor={draft.strategy.emergency_vwc_floor}
              p1DelayMin={draft.strategy.p1_delay_min}
              p3CutoffMin={draft.strategy.p3_cutoff_min}
            />
          )}

          {/* Core Room Physics */}
          <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4">
            <h3 className="mb-3 text-xs font-semibold uppercase tracking-wide text-zinc-400">
              Room Basics & Hydraulics
            </h3>
            <div className="grid gap-2.5 sm:grid-cols-3">
              <TextField
                label="Room ID"
                value={draft.id}
                onChange={(v) => setDraft({ ...draft, id: v.toLowerCase().replace(/[^a-z0-9_-]/g, "") })}
              />
              <TextField
                label="Room Name"
                value={draft.name}
                onChange={(v) => setDraft({ ...draft, name: v })}
              />
              <label className="flex items-end gap-2 pb-1.5 text-xs text-zinc-300">
                <input
                  type="checkbox"
                  checked={draft.shadow}
                  onChange={(e) => setDraft({ ...draft, shadow: e.target.checked })}
                  className="accent-amber-500"
                />
                Per-room Shadow (dry-run)
              </label>
              <TextField
                label="Lights On (HH:MM)"
                value={draft.lights_on}
                onChange={(v) => setDraft({ ...draft, lights_on: v })}
              />
              <TextField
                label="Lights Off (HH:MM)"
                value={draft.lights_off}
                onChange={(v) => setDraft({ ...draft, lights_off: v })}
              />
              <NumField
                label="Media Volume (L/plant)"
                value={draft.media_litres}
                step={0.1}
                onChange={(v) => setDraft({ ...draft, media_litres: v })}
              />
              <NumField
                label="Flow (L/h/plant)"
                value={draft.flow_lph_per_plant}
                step={0.1}
                onChange={(v) => setDraft({ ...draft, flow_lph_per_plant: v })}
              />
              <NumField
                label="Max Shot Fuse (s)"
                value={draft.hardware.max_shot_sec}
                step={30}
                onChange={(v) =>
                  setDraft({ ...draft, hardware: { ...draft.hardware, max_shot_sec: Math.round(v) } })
                }
              />
              <TextField
                label="Main Pump"
                value={draft.hardware.pump}
                list="xylem-switches"
                onChange={(v) =>
                  setDraft({ ...draft, hardware: { ...draft.hardware, pump: v } })
                }
              />
              <TextField
                label="Mainline Solenoid"
                value={draft.hardware.mainline || ""}
                list="xylem-switches"
                onChange={(v) =>
                  setDraft({ ...draft, hardware: { ...draft.hardware, mainline: v || null } })
                }
              />
              <TextField
                label="Pump Power Sensor (W)"
                value={draft.hardware.pump_power_sensor || ""}
                list="xylem-sensors"
                onChange={(v) =>
                  setDraft({
                    ...draft,
                    hardware: { ...draft.hardware, pump_power_sensor: v || null },
                  })
                }
              />
              <TextField
                label="Backup Pump"
                value={draft.hardware.backup_pump || ""}
                list="xylem-switches"
                onChange={(v) =>
                  setDraft({ ...draft, hardware: { ...draft.hardware, backup_pump: v || null } })
                }
              />
            </div>
          </div>
        </div>
      </div>

      {/* Zones */}
      <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
            Zone Valves & Probes ({draft.hardware.zones.length})
          </h3>
          <button
            onClick={() => {
              const nextId =
                draft.hardware.zones.reduce((m, z) => Math.max(m, z.id), 0) + 1;
              setDraft({
                ...draft,
                hardware: {
                  ...draft.hardware,
                  zones: [
                    ...draft.hardware.zones,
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
            className="inline-flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1 text-xs text-zinc-200 hover:border-zinc-500"
          >
            <Plus className="h-3.5 w-3.5" /> Add Zone
          </button>
        </div>

        <div className="space-y-2">
          {draft.hardware.zones.map((z, idx) => (
            <div
              key={z.id}
              className="grid gap-2 rounded-lg border border-zinc-800 bg-zinc-950/60 p-2.5 sm:grid-cols-12"
            >
              <div className="sm:col-span-2">
                <TextField
                  label={`Zone #${z.id}`}
                  value={z.name}
                  onChange={(v) => {
                    const zones = [...draft.hardware.zones];
                    zones[idx] = { ...z, name: v };
                    setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                  }}
                />
              </div>
              <div className="sm:col-span-3">
                <TextField
                  label="Valve Entity"
                  value={z.valve}
                  list="xylem-switches"
                  onChange={(v) => {
                    const zones = [...draft.hardware.zones];
                    zones[idx] = { ...z, valve: v };
                    setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                  }}
                />
              </div>
              <div className="sm:col-span-3">
                <TextField
                  label="VWC Sensor"
                  value={z.vwc_sensor || ""}
                  list="xylem-sensors"
                  onChange={(v) => {
                    const zones = [...draft.hardware.zones];
                    zones[idx] = { ...z, vwc_sensor: v || null };
                    setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                  }}
                />
              </div>
              <div className="sm:col-span-2">
                <TextField
                  label="Pore EC Sensor"
                  value={z.ec_sensor || ""}
                  list="xylem-sensors"
                  onChange={(v) => {
                    const zones = [...draft.hardware.zones];
                    zones[idx] = { ...z, ec_sensor: v || null };
                    setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                  }}
                />
              </div>
              <div className="flex items-end gap-1.5 sm:col-span-2">
                <NumField
                  label="Flow ×"
                  value={z.flow_multiplier}
                  step={0.05}
                  onChange={(v) => {
                    const zones = [...draft.hardware.zones];
                    zones[idx] = { ...z, flow_multiplier: v || 1 };
                    setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                  }}
                />
                {draft.hardware.zones.length > 1 && (
                  <button
                    onClick={() => {
                      const zones = draft.hardware.zones.filter((_, i) => i !== idx);
                      setDraft({ ...draft, hardware: { ...draft.hardware, zones } });
                    }}
                    className="rounded border border-zinc-800 p-1.5 text-zinc-500 hover:text-rose-400"
                    title="Remove zone"
                  >
                    <Trash2 className="h-3.5 w-3.5" />
                  </button>
                )}
              </div>
            </div>
          ))}
        </div>
      </div>

      {/* Hard Stops, Probes, Tank Recirc & Allowlist */}
      <div className="grid gap-4 lg:grid-cols-2">
        <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
            3 Hard Stops & Redundant Alerts
          </h3>
          <div className="grid gap-2.5 sm:grid-cols-2">
            <TextField
              label="Low Tank Float"
              value={draft.hard_stops.low_float?.entity || ""}
              list="xylem-bins"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  hard_stops: {
                    ...draft.hard_stops,
                    low_float: v
                      ? {
                          entity: v,
                          trip_state: draft.hard_stops.low_float?.trip_state || "off",
                        }
                      : null,
                  },
                })
              }
            />
            <TextField
              label="Float Trip State (on/off)"
              value={draft.hard_stops.low_float?.trip_state || "off"}
              onChange={(v) => {
                if (!draft.hard_stops.low_float) return;
                setDraft({
                  ...draft,
                  hard_stops: {
                    ...draft.hard_stops,
                    low_float: { ...draft.hard_stops.low_float, trip_state: v },
                  },
                });
              }}
            />
            <TextField
              label="Hold Switches (csv)"
              value={draft.hard_stops.hold_switches.join(", ")}
              onChange={(v) =>
                setDraft({
                  ...draft,
                  hard_stops: {
                    ...draft.hard_stops,
                    hold_switches: v
                      .split(",")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  },
                })
              }
            />
            <TextField
              label="Leak Sensors (csv)"
              value={draft.hard_stops.leak_sensors.join(", ")}
              onChange={(v) =>
                setDraft({
                  ...draft,
                  hard_stops: {
                    ...draft.hard_stops,
                    leak_sensors: v
                      .split(",")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  },
                })
              }
            />
            <TextField
              label="Feed EC Sensor"
              value={draft.alerts.feed_ec?.entity || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  alerts: {
                    ...draft.alerts,
                    feed_ec: v
                      ? {
                          entity: v,
                          min: draft.alerts.feed_ec?.min ?? 1.8,
                          max: draft.alerts.feed_ec?.max ?? 3.4,
                        }
                      : null,
                  },
                })
              }
            />
            <TextField
              label="Backup Feed EC"
              value={draft.alerts.backup_feed_ec || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({ ...draft, alerts: { ...draft.alerts, backup_feed_ec: v || null } })
              }
            />
            <TextField
              label="Feed pH Sensor"
              value={draft.alerts.feed_ph?.entity || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  alerts: {
                    ...draft.alerts,
                    feed_ph: v
                      ? {
                          entity: v,
                          min: draft.alerts.feed_ph?.min ?? 5.8,
                          max: draft.alerts.feed_ph?.max ?? 6.2,
                        }
                      : null,
                  },
                })
              }
            />
            <TextField
              label="Backup Feed pH"
              value={draft.alerts.backup_feed_ph || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({ ...draft, alerts: { ...draft.alerts, backup_feed_ph: v || null } })
              }
            />
            <TextField
              label="Tank Level Sensor"
              value={draft.alerts.tank_level_sensor || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({ ...draft, alerts: { ...draft.alerts, tank_level_sensor: v || null } })
              }
            />
            <TextField
              label="Notify Service / Script"
              value={draft.alerts.notify_service || ""}
              list="xylem-notify"
              onChange={(v) =>
                setDraft({ ...draft, alerts: { ...draft.alerts, notify_service: v || null } })
              }
            />
          </div>
        </div>

        <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-3">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
            Recirculation, Fuses & Recovery Allowlist
          </h3>
          <div className="grid gap-2.5 sm:grid-cols-2">
            <TextField
              label="Mix Pump"
              value={draft.chemistry.mix_pump || ""}
              list="xylem-switches"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  chemistry: { ...draft.chemistry, mix_pump: v || null },
                })
              }
            />
            <TextField
              label="Mix Return Valve"
              value={draft.chemistry.mix_valve || ""}
              list="xylem-switches"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  chemistry: { ...draft.chemistry, mix_valve: v || null },
                })
              }
            />
            <TextField
              label="Mix Watt Sensor"
              value={draft.chemistry.mix_power_sensor || ""}
              list="xylem-sensors"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  chemistry: { ...draft.chemistry, mix_power_sensor: v || null },
                })
              }
            />
            <NumField
              label="Min Recirc Watts (W)"
              value={draft.chemistry.mix_min_watts}
              step={10}
              onChange={(v) =>
                setDraft({ ...draft, chemistry: { ...draft.chemistry, mix_min_watts: v } })
              }
            />
            <NumField
              label="Mix Minutes"
              value={draft.chemistry.mix_minutes}
              step={1}
              onChange={(v) =>
                setDraft({
                  ...draft,
                  chemistry: { ...draft.chemistry, mix_minutes: Math.max(1, Math.round(v)) },
                })
              }
            />
            <NumField
              label="Max pH Dose Fuse (mL)"
              value={draft.chemistry.max_ph_dose_ml}
              step={5}
              onChange={(v) =>
                setDraft({ ...draft, chemistry: { ...draft.chemistry, max_ph_dose_ml: v } })
              }
            />
            <NumField
              label="Max Macro Dose Fuse (mL)"
              value={draft.chemistry.max_macro_dose_ml}
              step={25}
              onChange={(v) =>
                setDraft({ ...draft, chemistry: { ...draft.chemistry, max_macro_dose_ml: v } })
              }
            />
            <TextField
              label="Refill Action (allowlisted)"
              value={draft.chemistry.refill_action || ""}
              list="xylem-all"
              onChange={(v) =>
                setDraft({
                  ...draft,
                  chemistry: { ...draft.chemistry, refill_action: v || null },
                })
              }
            />
            <TextField
              label="RO Fill Valve (allowlisted)"
              value={draft.chemistry.fill_valve || ""}
              list="xylem-switches"
              onChange={(v) =>
                setDraft({ ...draft, chemistry: { ...draft.chemistry, fill_valve: v || null } })
              }
            />
            <TextField
              label="Sensor Node Restarts (csv)"
              value={draft.hardware.sensor_node_restarts.join(", ")}
              onChange={(v) =>
                setDraft({
                  ...draft,
                  hardware: {
                    ...draft.hardware,
                    sensor_node_restarts: v
                      .split(",")
                      .map((s) => s.trim())
                      .filter(Boolean),
                  },
                })
              }
            />
          </div>
        </div>
      </div>

      {/* Peristaltic Rack Mapping */}
      <div className="rounded-xl border border-zinc-800 bg-zinc-900/60 p-4 space-y-2.5">
        <div className="flex items-center justify-between">
          <h3 className="text-xs font-semibold uppercase tracking-wide text-zinc-400">
            Peristaltic Pumps ({draft.chemistry.pumps.length})
          </h3>
          <button
            onClick={() =>
              setDraft({
                ...draft,
                chemistry: {
                  ...draft.chemistry,
                  pumps: [
                    ...draft.chemistry.pumps,
                    {
                      id: `pump_${draft.chemistry.pumps.length + 1}`,
                      name: "New Pump",
                      role: "cleanse",
                      volume_entity: "",
                      start_entity: "",
                      power_entity: "",
                      flow_ml_min: 120,
                      batch_ml: 200,
                      stock_capacity_ml: 20_000,
                      stock_remaining_ml: 15_000,
                    },
                  ],
                },
              })
            }
            className="inline-flex items-center gap-1 rounded-lg border border-zinc-700 bg-zinc-950 px-2.5 py-1 text-xs text-zinc-200 hover:border-zinc-500"
          >
            <Plus className="h-3.5 w-3.5" /> Add Pump
          </button>
        </div>
        <div className="space-y-2">
          {draft.chemistry.pumps.map((p, idx) => (
            <div
              key={`${p.id}-${idx}`}
              className="grid gap-2 rounded-lg border border-zinc-800 bg-zinc-950/60 p-2.5 sm:grid-cols-12"
            >
              <div className="sm:col-span-2">
                <TextField
                  label="ID"
                  value={p.id}
                  onChange={(v) => {
                    const pumps = [...draft.chemistry.pumps];
                    pumps[idx] = { ...p, id: v };
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                />
              </div>
              <div className="sm:col-span-2">
                <TextField
                  label="Name"
                  value={p.name}
                  onChange={(v) => {
                    const pumps = [...draft.chemistry.pumps];
                    pumps[idx] = { ...p, name: v };
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                />
              </div>
              <label className="space-y-1 text-[11px] sm:col-span-2">
                <span className="text-zinc-400">Role</span>
                <select
                  value={p.role}
                  onChange={(e) => {
                    const pumps = [...draft.chemistry.pumps];
                    pumps[idx] = { ...p, role: e.target.value as PumpRole };
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                  className="w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 text-xs text-zinc-100"
                >
                  {PUMP_ROLE_OPTIONS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </label>
              <div className="sm:col-span-3">
                <TextField
                  label="Start Entity"
                  value={p.start_entity}
                  list="xylem-all"
                  onChange={(v) => {
                    const pumps = [...draft.chemistry.pumps];
                    pumps[idx] = { ...p, start_entity: v };
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                />
              </div>
              <div className="flex items-end gap-1.5 sm:col-span-3">
                <TextField
                  label="Volume Number Entity"
                  value={p.volume_entity || ""}
                  list="xylem-all"
                  onChange={(v) => {
                    const pumps = [...draft.chemistry.pumps];
                    pumps[idx] = { ...p, volume_entity: v || null };
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                />
                <button
                  onClick={() => {
                    const pumps = draft.chemistry.pumps.filter((_, i) => i !== idx);
                    setDraft({ ...draft, chemistry: { ...draft.chemistry, pumps } });
                  }}
                  className="rounded border border-zinc-800 p-1.5 text-zinc-500 hover:text-rose-400"
                  title="Remove pump"
                >
                  <Trash2 className="h-3.5 w-3.5" />
                </button>
              </div>
            </div>
          ))}
        </div>
      </div>
    </div>
  );
}

function SliderRow({
  label,
  value,
  min,
  max,
  step,
  suffix,
  onChange,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  suffix: string;
  onChange: (v: number) => void;
}) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-xs">
        <span className="text-zinc-300">{label}</span>
        <span className="font-mono text-emerald-300">
          {value} {suffix}
        </span>
      </div>
      <input
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        className="w-full accent-emerald-500"
      />
    </div>
  );
}

function TextField({
  label,
  value,
  list,
  onChange,
}: {
  label: string;
  value: string;
  list?: string;
  onChange: (v: string) => void;
}) {
  return (
    <label className="block space-y-1 text-[11px]">
      <span className="text-zinc-400">{label}</span>
      <input
        type="text"
        value={value}
        list={list}
        onChange={(e) => onChange(e.target.value)}
        className="w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono text-xs text-zinc-100 focus:border-emerald-500 focus:outline-none"
      />
    </label>
  );
}

function NumField({
  label,
  value,
  step,
  onChange,
}: {
  label: string;
  value: number;
  step: number;
  onChange: (v: number) => void;
}) {
  return (
    <label className="block w-full space-y-1 text-[11px]">
      <span className="text-zinc-400">{label}</span>
      <input
        type="number"
        step={step}
        value={value}
        onChange={(e) => onChange(Number(e.target.value))}
        className="w-full rounded border border-zinc-700 bg-zinc-950 px-2 py-1.5 font-mono text-xs text-zinc-100 focus:border-emerald-500 focus:outline-none"
      />
    </label>
  );
}
