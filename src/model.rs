use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagePreset {
    Veg,
    Stretch,
    Bulk,
    Finish,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum SensorDeadMode {
    /// Complete the scheduled P1 morning ramp shots, then hold until the VWC probe returns.
    #[default]
    TimedP1,
    /// Complete P1 morning ramp shots AND fire timed P2 maintenance shots at `p2_fallback_interval_min`.
    TimedP1AndP2,
    /// Do not fire automatic shots while VWC probe is dead (alert only).
    HoldAlert,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AthenaStrategy {
    pub stage: StagePreset,
    /// Minutes after lights-on before the first P1 shot fires (morning transpiration wake-up).
    pub p1_delay_min: u32,
    /// Each P1 shot volume as % of substrate volume (Athena textbook: 2.0–6.0%).
    pub p1_shot_pct: f64,
    /// Minutes between P1 ramp shots (Athena textbook: 15–30 min).
    pub p1_interval_min: u32,
    /// Maximum P1 shots per grow-day. Also used as exact count when running without VWC probes.
    pub p1_max_shots: u32,
    /// Transition early from P1 to P2 once VWC plateaus at field capacity (after >= 3 shots).
    pub p1_stop_on_plateau: bool,
    /// VWC drop (%) from today's peak that triggers a P2 maintenance shot. 0.0 = Generative (no P2).
    pub p2_trigger_db_pct: f64,
    /// Each P2 maintenance shot volume as % of substrate volume (Athena textbook: 1.5–3.0%).
    pub p2_shot_pct: f64,
    /// Minimum minutes between P2 maintenance shots.
    pub p2_min_interval_min: u32,
    /// Fallback interval (minutes) for P2 when VWC probe is unmapped or offline in `TimedP1AndP2`.
    #[serde(default = "default_p2_fallback_min")]
    pub p2_fallback_interval_min: u32,
    /// Minutes before lights-off when P3 overnight dryback begins (no more P1/P2 shots).
    pub p3_cutoff_min: u32,
    /// Emergency VWC (%) floor during P3/overnight; fires 1 rescue shot (max 1 per 2h) if breached. 0 = off.
    pub emergency_vwc_floor: f64,
    /// Graceful behavior when a configured VWC sensor goes unavailable or flatlines.
    #[serde(default)]
    pub sensor_dead_mode: SensorDeadMode,
}

fn default_p2_fallback_min() -> u32 {
    90
}

impl AthenaStrategy {
    pub fn for_stage(stage: StagePreset) -> Self {
        match stage {
            StagePreset::Veg => Self {
                stage,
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
                emergency_vwc_floor: 30.0,
                sensor_dead_mode: SensorDeadMode::TimedP1AndP2,
            },
            StagePreset::Stretch => Self {
                stage,
                p1_delay_min: 120,
                p1_shot_pct: 4.5,
                p1_interval_min: 25,
                p1_max_shots: 6,
                p1_stop_on_plateau: true,
                p2_trigger_db_pct: 0.0,
                p2_shot_pct: 2.0,
                p2_min_interval_min: 60,
                p2_fallback_interval_min: 0,
                p3_cutoff_min: 300,
                emergency_vwc_floor: 25.0,
                sensor_dead_mode: SensorDeadMode::TimedP1,
            },
            StagePreset::Bulk => Self {
                stage,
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
                emergency_vwc_floor: 28.0,
                sensor_dead_mode: SensorDeadMode::TimedP1AndP2,
            },
            StagePreset::Finish | StagePreset::Custom => Self {
                stage,
                p1_delay_min: 120,
                p1_shot_pct: 3.5,
                p1_interval_min: 25,
                p1_max_shots: 6,
                p1_stop_on_plateau: true,
                p2_trigger_db_pct: 0.0,
                p2_shot_pct: 2.0,
                p2_min_interval_min: 60,
                p2_fallback_interval_min: 0,
                p3_cutoff_min: 270,
                emergency_vwc_floor: 25.0,
                sensor_dead_mode: SensorDeadMode::TimedP1,
            },
        }
    }

    pub fn is_generative(&self) -> bool {
        self.p2_trigger_db_pct <= 0.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneConfig {
    pub id: u32,
    pub name: String,
    pub valve: String,
    #[serde(default)]
    pub vwc_sensor: Option<String>,
    #[serde(default)]
    pub ec_sensor: Option<String>,
    #[serde(default = "default_one")]
    pub flow_multiplier: f64,
}

fn default_one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutonomyMode {
    /// Brain diagnoses & proposes actions only; zero mutating tool execution.
    #[default]
    Observe,
    /// Brain sends alerts and may run bounded pH trims (<= 25 mL with recirc watt check).
    Assisted,
    /// Brain has full bounded tool authority subject to compiled Rust physics fuses & allowlists.
    Autopilot,
}

impl AutonomyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Observe => "observe",
            Self::Assisted => "assisted",
            Self::Autopilot => "autopilot",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareConfig {
    pub pump: String,
    #[serde(default)]
    pub mainline: Option<String>,
    #[serde(default = "default_max_shot_sec")]
    pub max_shot_sec: u32,
    #[serde(default)]
    pub pump_power_sensor: Option<String>,
    #[serde(default)]
    pub backup_pump: Option<String>,
    #[serde(default)]
    pub sensor_node_restarts: Vec<String>,
    pub zones: Vec<ZoneConfig>,
}

fn default_max_shot_sec() -> u32 {
    900
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FloatSwitchConfig {
    pub entity: String,
    /// State string that means the tank is LOW/EMPTY (e.g. `"off"` or `"on"`).
    #[serde(default = "default_trip_on")]
    pub trip_state: String,
}

fn default_trip_on() -> String {
    "on".to_string()
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HardStopsConfig {
    /// Physical low-level tank float switch (prevents running pump dry).
    #[serde(default)]
    pub low_float: Option<FloatSwitchConfig>,
    /// Physical leak binary_sensors (trip when `"on"`).
    #[serde(default)]
    pub leak_sensors: Vec<String>,
    /// Manual hold switches/booleans (pause watering while `"on"`, e.g. tank refill/dosing).
    #[serde(default)]
    pub hold_switches: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BandAlertConfig {
    pub entity: String,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SumpAlertConfig {
    pub entity: String,
    #[serde(default = "default_sump_w")]
    pub threshold_w: f64,
    #[serde(default = "default_sump_stuck_min")]
    pub stuck_min: u32,
}

fn default_sump_w() -> f64 {
    20.0
}
fn default_sump_stuck_min() -> u32 {
    30
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AlertsOnlyConfig {
    #[serde(default)]
    pub feed_ec: Option<BandAlertConfig>,
    #[serde(default)]
    pub backup_feed_ec: Option<String>,
    #[serde(default)]
    pub feed_ph: Option<BandAlertConfig>,
    #[serde(default)]
    pub backup_feed_ph: Option<String>,
    #[serde(default)]
    pub tank_level_sensor: Option<String>,
    #[serde(default)]
    pub sump_power: Option<SumpAlertConfig>,
    /// Home Assistant service target, e.g. `script/crop_steering_push` or `notify/mobile_app`.
    #[serde(default)]
    pub notify_service: Option<String>,
}

fn default_max_macro_dose_ml() -> f64 {
    500.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PumpRole {
    /// Athena Balance (Potassium Silicate): raises low pH (pH Up) AND goes in FIRST on batch fills.
    BalancePhUp,
    /// Acid / pH Down to lower high pH.
    PhDown,
    /// Athena Core (Calcium Nitrate + micros) — dosed after Balance premix, separated from Bloom.
    Core,
    /// Athena Bloom (flower macro).
    Bloom,
    /// Athena Grow (veg macro).
    Grow,
    /// Athena Fade (nitrogen-free late-flower finish, replaces Core).
    Fade,
    /// Athena Cleanse (hypochlorous acid root/line maintenance).
    Cleanse,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeriPumpConfig {
    pub id: String,
    pub name: String,
    pub role: PumpRole,
    /// ESPHome dose volume `number.*` entity (optional if using a timed `switch.*`).
    #[serde(default)]
    pub volume_entity: Option<String>,
    /// ESPHome start `button.*` entity, `script/*`, or timed relay `switch.*`.
    pub start_entity: String,
    /// Optional power enable/cutoff switch (`switch.*_power`).
    #[serde(default)]
    pub power_entity: Option<String>,
    /// Calibrated flow in mL/min (used for dose wait timing & timed switches).
    #[serde(default = "default_peri_flow")]
    pub flow_ml_min: f64,
    /// Full-tank batch recipe volume in mL.
    #[serde(default)]
    pub batch_ml: f64,
    #[serde(default = "default_stock_cap")]
    pub stock_capacity_ml: f64,
    #[serde(default = "default_stock_rem")]
    pub stock_remaining_ml: f64,
}

fn default_peri_flow() -> f64 {
    120.0
}
fn default_stock_cap() -> f64 {
    20_000.0
}
fn default_stock_rem() -> f64 {
    15_000.0
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TankChemistryConfig {
    #[serde(default = "default_tank_size_l")]
    pub tank_size_l: f64,
    /// Recirculation pump (can be same as irrigation main pump when `mix_valve` routes back to tank!).
    #[serde(default)]
    pub mix_pump: Option<String>,
    /// Tank recirculation return solenoid valve (closed during irrigation, open during mixing/dosing).
    #[serde(default)]
    pub mix_valve: Option<String>,
    /// Power sensor (W) to verify recirculation flow before injecting any chemical (0 = skip watt check).
    #[serde(default)]
    pub mix_power_sensor: Option<String>,
    #[serde(default = "default_mix_min_w")]
    pub mix_min_watts: f64,
    #[serde(default = "default_chem_mix_min")]
    pub mix_minutes: u32,
    #[serde(default = "default_ph_min")]
    pub target_ph_min: f64,
    #[serde(default = "default_ph_max")]
    pub target_ph_max: f64,
    #[serde(default = "default_max_ph_dose_ml")]
    pub max_ph_dose_ml: f64,
    #[serde(default = "default_max_macro_dose_ml")]
    pub max_macro_dose_ml: f64,
    #[serde(default = "default_ec_min")]
    pub target_ec_min: f64,
    #[serde(default = "default_ec_max")]
    pub target_ec_max: f64,
    #[serde(default)]
    pub refill_action: Option<String>,
    #[serde(default)]
    pub fill_valve: Option<String>,
    #[serde(default)]
    pub full_sensor: Option<String>,
    #[serde(default = "default_trip_on")]
    pub full_state: String,
    #[serde(default)]
    pub pumps: Vec<PeriPumpConfig>,
}

fn default_tank_size_l() -> f64 {
    200.0
}
fn default_mix_min_w() -> f64 {
    80.0
}
fn default_chem_mix_min() -> u32 {
    4
}
fn default_ph_min() -> f64 {
    5.8
}
fn default_ph_max() -> f64 {
    6.2
}
fn default_max_ph_dose_ml() -> f64 {
    35.0
}
fn default_ec_min() -> f64 {
    2.4
}
fn default_ec_max() -> f64 {
    3.2
}

impl Default for TankChemistryConfig {
    fn default() -> Self {
        Self {
            tank_size_l: 200.0,
            mix_pump: None,
            mix_valve: None,
            mix_power_sensor: None,
            mix_min_watts: 80.0,
            mix_minutes: 4,
            target_ph_min: 5.8,
            target_ph_max: 6.2,
            max_ph_dose_ml: 35.0,
            max_macro_dose_ml: 500.0,
            target_ec_min: 2.4,
            target_ec_max: 3.2,
            refill_action: None,
            fill_valve: None,
            full_sensor: None,
            full_state: "on".into(),
            pumps: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    /// Per-room dry-run mode (logs & charts shots without switching HA hardware).
    #[serde(default)]
    pub shadow: bool,
    /// Autonomy level for the Frontier Brain on this room (Observe / Assisted / Autopilot).
    #[serde(default)]
    pub autonomy: AutonomyMode,
    /// Lights-on clock time `"HH:MM"` (24h).
    pub lights_on: String,
    /// Lights-off clock time `"HH:MM"` (24h). Supports overnight schedules like `"22:00"` -> `"10:00"`.
    pub lights_off: String,
    /// Substrate volume per plant in litres (e.g. 8.3 L rockwool slab or 3.8 L 1-gal coco).
    pub media_litres: f64,
    /// Total dripper flow delivered to one plant in L/h (e.g. 2 × 1.2 L/h emitters = 2.4 L/h).
    pub flow_lph_per_plant: f64,
    pub strategy: AthenaStrategy,
    pub hardware: HardwareConfig,
    #[serde(default)]
    pub hard_stops: HardStopsConfig,
    #[serde(default)]
    pub alerts: AlertsOnlyConfig,
    #[serde(default)]
    pub chemistry: TankChemistryConfig,
}

impl RoomConfig {
    pub fn shot_ml(&self, shot_pct: f64) -> f64 {
        (self.media_litres * 1000.0 * (shot_pct / 100.0)).max(0.0)
    }

    pub fn shot_seconds(&self, shot_pct: f64, zone_flow_mult: f64) -> f64 {
        let ml = self.shot_ml(shot_pct);
        let eff_lph = (self.flow_lph_per_plant * zone_flow_mult).max(0.05);
        let ml_per_sec = (eff_lph * 1000.0) / 3600.0;
        let raw = ml / ml_per_sec;
        raw.clamp(1.0, self.hardware.max_shot_sec.max(5) as f64)
    }

    pub fn parse_hhmm(s: &str) -> Result<u32, String> {
        let parts: Vec<&str> = s.trim().split(':').collect();
        if parts.len() != 2 {
            return Err(format!("Invalid time '{s}', expected HH:MM"));
        }
        let h: u32 = parts[0]
            .parse()
            .map_err(|_| format!("Invalid hour in '{s}'"))?;
        let m: u32 = parts[1]
            .parse()
            .map_err(|_| format!("Invalid minute in '{s}'"))?;
        if h >= 24 || m >= 60 {
            return Err(format!("Time '{s}' out of 24-hour range"));
        }
        Ok(h * 60 + m)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty()
            || !self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return Err("Room id must contain only letters, digits, '-' or '_'".into());
        }
        if self.name.trim().is_empty() {
            return Err("Room name cannot be empty".into());
        }
        let on_min = Self::parse_hhmm(&self.lights_on)?;
        let off_min = Self::parse_hhmm(&self.lights_off)?;
        if on_min == off_min {
            return Err("Lights-on and lights-off times cannot be identical".into());
        }
        if !(0.2..=200.0).contains(&self.media_litres) {
            return Err("Substrate volume must be between 0.2 L and 200 L".into());
        }
        if !(0.1..=100.0).contains(&self.flow_lph_per_plant) {
            return Err("Flow per plant must be between 0.1 L/h and 100 L/h".into());
        }
        if self.hardware.pump.trim().is_empty() {
            return Err("Pump entity is required".into());
        }
        if self.hardware.zones.is_empty() {
            return Err("At least one zone valve is required".into());
        }
        let mut seen = std::collections::HashSet::new();
        for z in &self.hardware.zones {
            if !seen.insert(z.id) {
                return Err(format!("Duplicate zone id {}", z.id));
            }
            if z.valve.trim().is_empty() {
                return Err(format!("Zone '{}' valve entity is required", z.name));
            }
        }
        if !(0.5..=25.0).contains(&self.strategy.p1_shot_pct) {
            return Err("P1 shot size must be between 0.5% and 25%".into());
        }
        if self.strategy.p1_max_shots == 0 || self.strategy.p1_max_shots > 40 {
            return Err("P1 max shots must be between 1 and 40".into());
        }
        if self.strategy.p1_interval_min == 0 {
            return Err("P1 interval must be at least 1 minute".into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    P1Ramp,
    P2Maintain,
    P3Dryback,
}

impl Phase {
    pub fn label(&self) -> &'static str {
        match self {
            Self::P1Ramp => "P1 Ramp",
            Self::P2Maintain => "P2 Maintain",
            Self::P3Dryback => "P3 Dryback",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ZoneRuntimeState {
    pub grow_day_key: i64,
    pub p1_shots_today: u32,
    pub p2_shots_today: u32,
    pub rescue_shots_today: u32,
    pub delivered_ml_today: f64,
    pub p1_completed: bool,
    pub plateau_streaks: u32,
    pub vwc_at_last_p1: Option<f64>,
    pub peak_vwc_today: Option<f64>,
    pub prev_day_peak_vwc: Option<f64>,
    pub morning_trough_vwc: Option<f64>,
    pub overnight_dryback_pct: Option<f64>,
    pub last_shot_at: Option<DateTime<Utc>>,
    pub last_rescue_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoomRuntimeState {
    pub latched_fault: Option<String>,
    /// Per-zone isolated faults (e.g. one row's valve failed to open) so healthy rows keep watering!
    #[serde(default)]
    pub isolated_zones: std::collections::BTreeMap<u32, String>,
    /// Persisted grow-day key for daily dose budget accounting.
    #[serde(default)]
    pub daily_dose_day_key: i64,
    /// Total mL dosed per peristaltic pump during `daily_dose_day_key`.
    #[serde(default)]
    pub daily_dosed_ml: std::collections::BTreeMap<String, f64>,
    pub zones: std::collections::BTreeMap<u32, ZoneRuntimeState>,
}

fn default_true() -> bool {
    true
}

fn default_brain_provider() -> String {
    "anthropic".into()
}

fn default_brain_model() -> String {
    "claude-sonnet-4-5".into()
}

fn default_wake_debounce_min() -> u32 {
    15
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_brain_provider")]
    pub provider: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_brain_model")]
    pub model: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default = "crate::brain::default_playbook_md")]
    pub playbook_md: String,
    /// What is true for this site only. Kept apart from the playbook so updates never touch it.
    #[serde(default)]
    pub site_notes_md: String,
    #[serde(default = "default_true")]
    pub wake_on_alerts: bool,
    #[serde(default = "default_wake_debounce_min")]
    pub wake_debounce_min: u32,
}

impl Default for BrainConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            provider: default_brain_provider(),
            api_key: String::new(),
            model: default_brain_model(),
            base_url: String::new(),
            playbook_md: crate::brain::default_playbook_md(),
            site_notes_md: String::new(),
            wake_on_alerts: true,
            wake_debounce_min: default_wake_debounce_min(),
        }
    }
}

impl BrainConfig {
    pub fn to_view(&self) -> BrainConfigView {
        let trimmed = self.api_key.trim();
        let configured = !trimmed.is_empty();
        let hint = if configured {
            let tail: String = trimmed
                .chars()
                .rev()
                .take(4)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            Some(format!("...{tail}"))
        } else {
            None
        };
        BrainConfigView {
            enabled: self.enabled,
            provider: self.provider.clone(),
            api_key_configured: configured,
            api_key_hint: hint,
            model: self.model.clone(),
            base_url: self.base_url.clone(),
            playbook_md: self.playbook_md.clone(),
            site_notes_md: self.site_notes_md.clone(),
            wake_on_alerts: self.wake_on_alerts,
            wake_debounce_min: self.wake_debounce_min,
        }
    }
}

/// Safe outbound view of `BrainConfig` — NEVER serializes the raw API key.
#[derive(Debug, Clone, Serialize)]
pub struct BrainConfigView {
    pub enabled: bool,
    pub provider: String,
    pub api_key_configured: bool,
    pub api_key_hint: Option<String>,
    pub model: String,
    pub base_url: String,
    pub playbook_md: String,
    pub site_notes_md: String,
    pub wake_on_alerts: bool,
    pub wake_debounce_min: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainToolCallLog {
    pub tool: String,
    pub input: serde_json::Value,
    pub output: serde_json::Value,
    pub executed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrainRunRecord {
    pub id: i64,
    pub room_id: Option<String>,
    pub trigger: String,
    pub autonomy: String,
    pub diagnosis: String,
    pub tools: Vec<BrainToolCallLog>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimPoint {
    pub hour_from_lights_on: f64,
    pub vwc: f64,
    pub phase: Phase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimShot {
    pub hour_from_lights_on: f64,
    pub phase: Phase,
    pub ml: f64,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurvePreview {
    pub p1_shot_ml: f64,
    pub p1_shot_sec: f64,
    pub p2_shot_ml: f64,
    pub p2_shot_sec: f64,
    pub total_litres_per_plant: f64,
    pub expected_overnight_db_pct: f64,
    pub steering_mode: &'static str,
    pub points: Vec<SimPoint>,
    pub shots: Vec<SimShot>,
}

/// Generates a deterministic 24-hour Athena VWC & shot preview curve starting from lights-on.
pub fn simulate_24h(cfg: &RoomConfig) -> CurvePreview {
    let on_min = RoomConfig::parse_hhmm(&cfg.lights_on).unwrap_or(0);
    let off_min = RoomConfig::parse_hhmm(&cfg.lights_off).unwrap_or(720);
    let light_dur_min = if off_min > on_min {
        off_min - on_min
    } else {
        1440 - on_min + off_min
    };
    let light_h = light_dur_min as f64 / 60.0;

    let st = &cfg.strategy;
    let p1_ml = cfg.shot_ml(st.p1_shot_pct);
    let p1_sec = cfg.shot_seconds(st.p1_shot_pct, 1.0);
    let p2_ml = cfg.shot_ml(st.p2_shot_pct);
    let p2_sec = cfg.shot_seconds(st.p2_shot_pct, 1.0);

    let p1_start_h = st.p1_delay_min as f64 / 60.0;
    let p1_int_h = (st.p1_interval_min.max(1) as f64) / 60.0;
    let mut p1_times = Vec::new();
    for i in 0..st.p1_max_shots {
        let t = p1_start_h + (i as f64) * p1_int_h;
        if t < (light_h - st.p3_cutoff_min as f64 / 60.0).max(p1_start_h + 0.1) {
            p1_times.push(t);
        }
    }
    let p1_end_h = p1_times.last().copied().unwrap_or(p1_start_h);
    let p3_start_h = (light_h - st.p3_cutoff_min as f64 / 60.0).max(p1_end_h + 0.25);

    let field_cap = 62.0_f64;
    let mut vwc: f64 = if st.is_generative() { 39.0 } else { 48.0 };
    let mut peak: f64 = vwc;
    let mut last_p2_h = p1_end_h;
    let p2_min_h = (st.p2_min_interval_min.max(5) as f64) / 60.0;

    let mut points = Vec::with_capacity(289);
    let mut shots = Vec::new();

    for step in 0..=288 {
        let h = (step as f64) * (5.0 / 60.0);
        let dt = 5.0 / 60.0;
        let transp = if h < light_h {
            if st.is_generative() { 2.45 } else { 2.15 }
        } else {
            0.75
        };
        if step > 0 {
            vwc = (vwc - transp * dt).max(20.0);
        }

        let phase = if h < p1_start_h || h >= p3_start_h {
            Phase::P3Dryback
        } else if h <= p1_end_h + 0.05 {
            Phase::P1Ramp
        } else {
            Phase::P2Maintain
        };

        for &st_h in &p1_times {
            if (h - st_h).abs() < 0.041 {
                vwc = (vwc + (st.p1_shot_pct * 1.15).max(2.0)).min(field_cap + 1.5);
                peak = peak.max(vwc);
                shots.push(SimShot {
                    hour_from_lights_on: h,
                    phase: Phase::P1Ramp,
                    ml: p1_ml,
                    duration_s: p1_sec,
                });
            }
        }

        if st.p2_trigger_db_pct > 0.0
            && h > p1_end_h + 0.15
            && h < p3_start_h
            && (peak - vwc) >= st.p2_trigger_db_pct
            && (h - last_p2_h) >= p2_min_h
        {
            vwc = (vwc + st.p2_shot_pct * 1.15).min(field_cap);
            last_p2_h = h;
            shots.push(SimShot {
                hour_from_lights_on: h,
                phase: Phase::P2Maintain,
                ml: p2_ml,
                duration_s: p2_sec,
            });
        }

        points.push(SimPoint {
            hour_from_lights_on: h,
            vwc,
            phase,
        });
    }

    let total_ml: f64 = shots.iter().map(|s| s.ml).sum();
    let end_vwc = points.last().map(|p| p.vwc).unwrap_or(vwc);
    let db_pct = if peak > 1.0 {
        ((peak - end_vwc) / peak * 100.0).max(0.0)
    } else {
        0.0
    };

    CurvePreview {
        p1_shot_ml: p1_ml,
        p1_shot_sec: p1_sec,
        p2_shot_ml: p2_ml,
        p2_shot_sec: p2_sec,
        total_litres_per_plant: total_ml / 1000.0,
        expected_overnight_db_pct: (db_pct * 10.0).round() / 10.0,
        steering_mode: if st.is_generative() {
            "Generative"
        } else {
            "Vegetative"
        },
        points,
        shots,
    }
}
