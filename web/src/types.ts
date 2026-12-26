export type StagePreset = "veg" | "stretch" | "bulk" | "finish" | "custom";
export type SensorDeadMode = "timed_p1" | "timed_p1_and_p2" | "hold_alert";
export type Phase = "p1_ramp" | "p2_maintain" | "p3_dryback";
export type AutonomyMode = "observe" | "assisted" | "autopilot";
export type PumpRole =
  | "balance_ph_up"
  | "ph_down"
  | "core"
  | "bloom"
  | "grow"
  | "fade"
  | "cleanse";

export interface AthenaStrategy {
  stage: StagePreset;
  p1_delay_min: number;
  p1_shot_pct: number;
  p1_interval_min: number;
  p1_max_shots: number;
  p1_stop_on_plateau: boolean;
  p2_trigger_db_pct: number;
  p2_shot_pct: number;
  p2_min_interval_min: number;
  p2_fallback_interval_min: number;
  p3_cutoff_min: number;
  emergency_vwc_floor: number;
  sensor_dead_mode: SensorDeadMode;
}

export interface ZoneConfig {
  id: number;
  name: string;
  valve: string;
  vwc_sensor?: string | null;
  ec_sensor?: string | null;
  flow_multiplier: number;
}

export interface HardwareConfig {
  pump: string;
  mainline?: string | null;
  max_shot_sec: number;
  pump_power_sensor?: string | null;
  backup_pump?: string | null;
  sensor_node_restarts: string[];
  zones: ZoneConfig[];
}

export interface FloatSwitchConfig {
  entity: string;
  trip_state: string;
}

export interface HardStopsConfig {
  low_float?: FloatSwitchConfig | null;
  leak_sensors: string[];
  hold_switches: string[];
}

export interface BandAlertConfig {
  entity: string;
  min: number;
  max: number;
}

export interface SumpAlertConfig {
  entity: string;
  threshold_w: number;
  stuck_min: number;
}

export interface AlertsOnlyConfig {
  feed_ec?: BandAlertConfig | null;
  backup_feed_ec?: string | null;
  feed_ph?: BandAlertConfig | null;
  backup_feed_ph?: string | null;
  tank_level_sensor?: string | null;
  sump_power?: SumpAlertConfig | null;
  notify_service?: string | null;
}

export interface PeriPumpConfig {
  id: string;
  name: string;
  role: PumpRole;
  volume_entity?: string | null;
  start_entity: string;
  power_entity?: string | null;
  flow_ml_min: number;
  batch_ml: number;
  stock_capacity_ml: number;
  stock_remaining_ml: number;
}

export interface TankChemistryConfig {
  tank_size_l: number;
  mix_pump?: string | null;
  mix_valve?: string | null;
  mix_power_sensor?: string | null;
  mix_min_watts: number;
  mix_minutes: number;
  target_ph_min: number;
  target_ph_max: number;
  max_ph_dose_ml: number;
  max_macro_dose_ml: number;
  target_ec_min: number;
  target_ec_max: number;
  refill_action?: string | null;
  fill_valve?: string | null;
  full_sensor?: string | null;
  full_state: string;
  pumps: PeriPumpConfig[];
}

export interface RoomConfig {
  id: string;
  name: string;
  enabled: boolean;
  shadow: boolean;
  autonomy: AutonomyMode;
  lights_on: string;
  lights_off: string;
  media_litres: number;
  flow_lph_per_plant: number;
  strategy: AthenaStrategy;
  hardware: HardwareConfig;
  hard_stops: HardStopsConfig;
  alerts: AlertsOnlyConfig;
  chemistry: TankChemistryConfig;
}

export type HardStop =
  | { kind: "master_off" }
  | { kind: "hardware_fault"; reason: string; latched: boolean }
  | { kind: "manual_hold"; entity: string };

export interface ActiveAlert {
  key: string;
  code: string;
  message: string;
}

export interface ActiveShotInfo {
  room_id: string;
  zone_id: number;
  zone_name: string;
  phase: Phase;
  reason: string;
  started_at: string;
  target_s: number;
  elapsed_s: number;
  target_ml: number;
  shadow: boolean;
}

export interface ActiveChemistryJob {
  room_id: string;
  kind: string;
  summary: string;
  step: string;
  started_at: string;
  elapsed_s: number;
  total_est_s: number;
}

export interface ZoneEvaluation {
  phase: Phase;
  lights_are_on: boolean;
  minutes_since_lights_on: number;
  minutes_until_p3: number;
  status_line: string;
  next_shot_in_sec?: number | null;
  using_timed_fallback: boolean;
}

export interface ZoneRuntimeState {
  grow_day_key: number;
  p1_shots_today: number;
  p2_shots_today: number;
  rescue_shots_today: number;
  delivered_ml_today: number;
  p1_completed: boolean;
  peak_vwc_today?: number | null;
  morning_trough_vwc?: number | null;
  overnight_dryback_pct?: number | null;
  last_shot_at?: string | null;
}

export interface ZoneLiveView {
  id: number;
  name: string;
  valve: string;
  vwc_sensor?: string | null;
  ec_sensor?: string | null;
  vwc?: number | null;
  ec?: number | null;
  sensor_status:
    | { kind: "unmapped" }
    | { kind: "live"; detail: number }
    | { kind: "offline"; detail: string };
  isolated_fault?: string | null;
  eval?: ZoneEvaluation | null;
  runtime: ZoneRuntimeState;
  p1_shot_ml: number;
  p1_shot_sec: number;
  p2_shot_ml: number;
  p2_shot_sec: number;
}

export interface SimPoint {
  hour_from_lights_on: number;
  vwc: number;
  phase: Phase;
}

export interface SimShot {
  hour_from_lights_on: number;
  phase: Phase;
  ml: number;
  duration_s: number;
}

export interface CurvePreview {
  p1_shot_ml: number;
  p1_shot_sec: number;
  p2_shot_ml: number;
  p2_shot_sec: number;
  total_litres_per_plant: number;
  expected_overnight_db_pct: number;
  steering_mode: string;
  points: SimPoint[];
  shots: SimShot[];
}

export interface ShotRecord {
  id: number;
  room_id: string;
  zone_id: number;
  zone_name: string;
  phase: string;
  reason: string;
  started_at: string;
  duration_s: number;
  target_s: number;
  delivered_ml: number;
  vwc_before?: number | null;
  vwc_after?: number | null;
  status: string;
}

export interface EventRecord {
  id: number;
  room_id: string;
  severity: string;
  code: string;
  message: string;
  created_at: string;
  acked: boolean;
}

export interface BrainToolCallLog {
  tool: string;
  input: Record<string, unknown>;
  output: Record<string, unknown>;
  executed: boolean;
}

export interface BrainRunRecord {
  id: number;
  room_id?: string | null;
  trigger: string;
  autonomy: string;
  diagnosis: string;
  tools: BrainToolCallLog[];
  created_at: string;
}

export interface BrainConfigView {
  enabled: boolean;
  provider: "anthropic" | "openai_compatible";
  api_key_configured: boolean;
  api_key_hint?: string | null;
  model: string;
  base_url: string;
  playbook_md: string;
  site_notes_md: string;
  wake_on_alerts: boolean;
  wake_debounce_min: number;
}

export interface BrainConfigUpdate {
  enabled: boolean;
  provider: "anthropic" | "openai_compatible";
  model: string;
  base_url: string;
  api_key?: string;
  clear_api_key?: boolean;
  playbook_md: string;
  site_notes_md: string;
  wake_on_alerts: boolean;
  wake_debounce_min: number;
}

export interface BrainStateResponse {
  config: BrainConfigView;
  runs: BrainRunRecord[];
  default_playbook_md: string;
}

export interface DoseExecutionReport {
  pump_id: string;
  pump_name: string;
  ml_dosed: number;
  ph_before?: number | null;
  ph_after?: number | null;
  ec_before?: number | null;
  ec_after?: number | null;
  watts_confirmed?: number | null;
  shadow: boolean;
  summary: string;
}

export interface RoomLiveView {
  config: RoomConfig;
  effective_shadow: boolean;
  hard_stop?: HardStop | null;
  active_chemistry?: ActiveChemistryJob | null;
  latest_brain_run?: BrainRunRecord | null;
  alerts: ActiveAlert[];
  active_shot?: ActiveShotInfo | null;
  feed_ec?: number | null;
  feed_ec_failover: boolean;
  feed_ph?: number | null;
  feed_ph_failover: boolean;
  tank_level_pct?: number | null;
  zones: ZoneLiveView[];
  preview: CurvePreview;
  recent_shots: ShotRecord[];
  recent_events: EventRecord[];
}

export interface SystemSnapshot {
  version: string;
  global_shadow: boolean;
  ha_mode: string;
  ha_connected: boolean;
  brain_configured: boolean;
  now_utc: string;
  rooms: RoomLiveView[];
}

export interface EntityPickerItem {
  entity_id: string;
  domain: string;
  friendly_name: string;
  state: string;
  unit?: string | null;
}

export const STAGE_PRESETS: Record<
  Exclude<StagePreset, "custom">,
  {
    title: string;
    subtitle: string;
    steering: "Vegetative" | "Generative";
    targetDb: string;
    runoff: string;
    strategy: AthenaStrategy;
  }
> = {
  veg: {
    title: "1. Vegetative",
    subtitle: "Small drybacks · frequent shots · rapid root & canopy growth",
    steering: "Vegetative",
    targetDb: "15–20%",
    runoff: "10–15%",
    strategy: {
      stage: "veg",
      p1_delay_min: 60,
      p1_shot_pct: 2.5,
      p1_interval_min: 15,
      p1_max_shots: 8,
      p1_stop_on_plateau: true,
      p2_trigger_db_pct: 3.5,
      p2_shot_pct: 2.0,
      p2_min_interval_min: 40,
      p2_fallback_interval_min: 90,
      p3_cutoff_min: 120,
      emergency_vwc_floor: 30,
      sensor_dead_mode: "timed_p1_and_p2",
    },
  },
  stretch: {
    title: "2. Stretch (W1–3)",
    subtitle: "Deep drybacks · larger P1 shots · stack pore EC to set flower sites",
    steering: "Generative",
    targetDb: "30–45%",
    runoff: "1–5%",
    strategy: {
      stage: "stretch",
      p1_delay_min: 120,
      p1_shot_pct: 4.5,
      p1_interval_min: 25,
      p1_max_shots: 6,
      p1_stop_on_plateau: true,
      p2_trigger_db_pct: 0,
      p2_shot_pct: 2.0,
      p2_min_interval_min: 60,
      p2_fallback_interval_min: 0,
      p3_cutoff_min: 300,
      emergency_vwc_floor: 25,
      sensor_dead_mode: "timed_p1",
    },
  },
  bulk: {
    title: "3. Bulk (W4–7)",
    subtitle: "Moderate drybacks · active P2 maintenance · flush excess salts",
    steering: "Vegetative",
    targetDb: "18–25%",
    runoff: "8–15%",
    strategy: {
      stage: "bulk",
      p1_delay_min: 90,
      p1_shot_pct: 3.0,
      p1_interval_min: 20,
      p1_max_shots: 7,
      p1_stop_on_plateau: true,
      p2_trigger_db_pct: 4.0,
      p2_shot_pct: 2.0,
      p2_min_interval_min: 45,
      p2_fallback_interval_min: 90,
      p3_cutoff_min: 150,
      emergency_vwc_floor: 28,
      sensor_dead_mode: "timed_p1_and_p2",
    },
  },
  finish: {
    title: "4. Finish (W8–9+)",
    subtitle: "Generative ripening · deep overnight dryback · lower feed EC / Fade",
    steering: "Generative",
    targetDb: "30–45%",
    runoff: "1–7%",
    strategy: {
      stage: "finish",
      p1_delay_min: 120,
      p1_shot_pct: 3.5,
      p1_interval_min: 25,
      p1_max_shots: 6,
      p1_stop_on_plateau: true,
      p2_trigger_db_pct: 0,
      p2_shot_pct: 2.0,
      p2_min_interval_min: 60,
      p2_fallback_interval_min: 0,
      p3_cutoff_min: 270,
      emergency_vwc_floor: 25,
      sensor_dead_mode: "timed_p1",
    },
  },
};
