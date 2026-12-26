use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::engine::{SensorReading, VWC_MAX_PLAUSIBLE, VWC_MIN_PLAUSIBLE};
use crate::ha::HaEntityState;
use crate::model::{RoomConfig, RoomRuntimeState};

/// Only 3 classes of Hard Stop exist in Xylem. Nothing else can ever veto irrigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HardStop {
    /// #1: Human turned the Room Master Switch OFF.
    MasterOff,
    /// #2: Physical hardware protection (latched stuck-open valve, wet leak sensor, or tripped low-tank float).
    HardwareFault { reason: String, latched: bool },
    /// #3: Active manual hold switch (e.g., tank refill / dosing active).
    ManualHold { entity: String },
}

impl HardStop {
    pub fn summary(&self) -> String {
        match self {
            Self::MasterOff => "Master switch is OFF".into(),
            Self::HardwareFault { reason, .. } => format!("Hardware stop: {reason}"),
            Self::ManualHold { entity } => format!("Paused by hold switch ({entity})"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveAlert {
    pub key: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Default)]
pub struct SafetyMonitor {
    hold_since: HashMap<String, DateTime<Utc>>,
    sump_on_since: HashMap<String, DateTime<Utc>>,
    /// Rooms whose pump is switched on but draws nothing, and since when.
    pump_dry_since: HashMap<String, DateTime<Utc>>,
    /// Rooms where that lasted long enough to be real. Stays until the pump is seen working.
    pump_dead: HashSet<String>,
    last_notified: HashMap<String, DateTime<Utc>>,
}

/// A running irrigation pump draws hundreds of watts. Under this it is not pumping.
const PUMP_RUNNING_MIN_W: f64 = 10.0;
/// Power sensors lag the switch by a few seconds.
const PUMP_NO_POWER_SEC: i64 = 30;

impl SafetyMonitor {
    /// Checks the ONLY 3 conditions allowed to stop watering.
    pub fn check_hard_stop(
        &mut self,
        room: &RoomConfig,
        runtime: &mut RoomRuntimeState,
        ha_states: &HashMap<String, HaEntityState>,
        now: DateTime<Utc>,
    ) -> Option<HardStop> {
        // 1. Master switch OFF
        if !room.enabled {
            return Some(HardStop::MasterOff);
        }

        // 2a. Latched hardware fault (e.g. valve failed to close or leak previously latched)
        if let Some(reason) = &runtime.latched_fault {
            return Some(HardStop::HardwareFault {
                reason: reason.clone(),
                latched: true,
            });
        }

        // 2b. Physical leak sensors (latches immediately if wet)
        for leak_id in &room.hard_stops.leak_sensors {
            if leak_id.trim().is_empty() {
                continue;
            }
            if let Some(st) = ha_states.get(leak_id)
                && st.state.eq_ignore_ascii_case("on")
            {
                let msg = format!("Leak sensor {leak_id} detected water");
                runtime.latched_fault = Some(msg.clone());
                return Some(HardStop::HardwareFault {
                    reason: msg,
                    latched: true,
                });
            }
        }

        // 2c. Physical low-tank float switch (protects pump from running dry)
        if let Some(fl) = &room.hard_stops.low_float
            && !fl.entity.trim().is_empty()
        {
            match ha_states.get(&fl.entity) {
                Some(st) if st.is_available() => {
                    if st.state.eq_ignore_ascii_case(&fl.trip_state) {
                        return Some(HardStop::HardwareFault {
                            reason: format!("Low tank float ({}) reads '{}'", fl.entity, st.state),
                            latched: false,
                        });
                    }
                }
                _ => {
                    return Some(HardStop::HardwareFault {
                        reason: format!(
                            "Low tank float ({}) is unavailable — failing closed to protect pump",
                            fl.entity
                        ),
                        latched: false,
                    });
                }
            }
        }

        // 3. Manual hold switches (e.g. nutrient_dosing_active / fill_mode)
        let mut active_hold = None;
        for hold_id in &room.hard_stops.hold_switches {
            if hold_id.trim().is_empty() {
                continue;
            }
            let is_on = ha_states
                .get(hold_id)
                .map(|s| s.state.eq_ignore_ascii_case("on"))
                .unwrap_or(false);
            let key = format!("{}:{}", room.id, hold_id);
            if is_on {
                self.hold_since.entry(key).or_insert(now);
                if active_hold.is_none() {
                    active_hold = Some(hold_id.clone());
                }
            } else {
                self.hold_since.remove(&key);
            }
        }
        if let Some(entity) = active_hold {
            return Some(HardStop::ManualHold { entity });
        }

        None
    }

    /// Evaluates ALL non-blocking alerts (Feed EC, Feed pH, VWC probes, Sump stuck-on, Forgotten Hold >45m).
    /// NEVER blocks watering.
    pub fn evaluate_alerts(
        &mut self,
        room: &RoomConfig,
        ha_states: &HashMap<String, HaEntityState>,
        now: DateTime<Utc>,
    ) -> Vec<ActiveAlert> {
        let mut out = Vec::new();

        // Low tank float alert (wakes Brain even while HardStop protects pump)
        if let Some(fl) = &room.hard_stops.low_float
            && !fl.entity.trim().is_empty()
            && let Some(st) = ha_states.get(&fl.entity)
            && st.is_available()
            && st.state.eq_ignore_ascii_case(&fl.trip_state)
        {
            out.push(ActiveAlert {
                key: format!("{}:low_tank", room.id),
                code: "LOW_TANK",
                message: format!(
                    "{}: Low tank float ({}) tripped ('{}') — pump protected until tank refills.",
                    room.name, fl.entity, st.state
                ),
            });
        }

        // Feed EC band check — NEVER blocks watering (fixes the F2 Week 9 flush 2.1 EC starvation bug!)
        if let Some(ec_cfg) = &room.alerts.feed_ec
            && !ec_cfg.entity.trim().is_empty()
        {
            match resolve_probe(
                Some(ec_cfg.entity.as_str()),
                room.alerts.backup_feed_ec.as_deref(),
                0.05,
                15.0,
                ha_states,
            ) {
                Some((v, used_backup)) if v < ec_cfg.min || v > ec_cfg.max => {
                    out.push(ActiveAlert {
                        key: format!("{}:feed_ec", room.id),
                        code: "FEED_EC",
                        message: format!(
                            "{}: Feed EC{} reads {:.2} mS/cm (target {:.2}–{:.2}). Watering continues.",
                            room.name,
                            if used_backup { " (backup probe)" } else { "" },
                            v,
                            ec_cfg.min,
                            ec_cfg.max
                        ),
                    });
                }
                None => {
                    out.push(ActiveAlert {
                        key: format!("{}:feed_ec_unavail", room.id),
                        code: "FEED_EC_OFFLINE",
                        message: format!(
                            "{}: Feed EC probe ({}) is unavailable. Watering continues.",
                            room.name, ec_cfg.entity
                        ),
                    });
                }
                _ => {}
            }
        }

        // Feed pH band check — NEVER blocks watering
        if let Some(ph_cfg) = &room.alerts.feed_ph
            && !ph_cfg.entity.trim().is_empty()
        {
            match resolve_probe(
                Some(ph_cfg.entity.as_str()),
                room.alerts.backup_feed_ph.as_deref(),
                3.0,
                10.5,
                ha_states,
            ) {
                Some((v, used_backup)) if v < ph_cfg.min || v > ph_cfg.max => {
                    out.push(ActiveAlert {
                        key: format!("{}:feed_ph", room.id),
                        code: "FEED_PH",
                        message: format!(
                            "{}: Feed pH{} reads {:.2} (target {:.2}–{:.2}). Watering continues.",
                            room.name,
                            if used_backup { " (backup probe)" } else { "" },
                            v,
                            ph_cfg.min,
                            ph_cfg.max
                        ),
                    });
                }
                None => {
                    out.push(ActiveAlert {
                        key: format!("{}:feed_ph_unavail", room.id),
                        code: "FEED_PH_OFFLINE",
                        message: format!(
                            "{}: Feed pH probe ({}) is unavailable. Watering continues.",
                            room.name, ph_cfg.entity
                        ),
                    });
                }
                _ => {}
            }
        }

        // VWC sensor health per zone
        for z in &room.hardware.zones {
            if let SensorReading::Offline(why) = read_zone_vwc(z.vwc_sensor.as_deref(), ha_states) {
                out.push(ActiveAlert {
                    key: format!("{}:vwc_{}", room.id, z.id),
                    code: "VWC_OFFLINE",
                    message: format!(
                        "{} {}: VWC probe offline ({}) — running {:?} fallback.",
                        room.name, z.name, why, room.strategy.sensor_dead_mode
                    ),
                });
            }
        }

        // Pump switched on but drawing nothing: valves open, every shot looks fine, no water moves.
        // Watched in shadow too, because whatever is really watering uses the same pump.
        let pump_on = ha_states
            .get(&room.hardware.pump)
            .is_some_and(|s| s.state.eq_ignore_ascii_case("on"));
        let watts = room
            .hardware
            .pump_power_sensor
            .as_ref()
            .and_then(|eid| ha_states.get(eid))
            .and_then(|s| s.as_f64());
        match watts {
            Some(w) if pump_on && w < PUMP_RUNNING_MIN_W => {
                let since = *self.pump_dry_since.entry(room.id.clone()).or_insert(now);
                if (now - since).num_seconds() >= PUMP_NO_POWER_SEC {
                    self.pump_dead.insert(room.id.clone());
                }
            }
            Some(_) if pump_on => {
                self.pump_dry_since.remove(&room.id);
                self.pump_dead.remove(&room.id);
            }
            _ => {
                self.pump_dry_since.remove(&room.id);
            }
        }
        if self.pump_dead.contains(&room.id) {
            out.push(ActiveAlert {
                key: format!("{}:pump_no_power", room.id),
                code: "PUMP_NO_POWER",
                message: format!(
                    "{}: Pump ({}) was switched on but drew no power. No water is reaching the plants. Check its plug and breaker.",
                    room.name, room.hardware.pump
                ),
            });
        }

        // Sump pump stuck ON watcher (> threshold_w continuously for >= stuck_min)
        if let Some(sump) = &room.alerts.sump_power
            && !sump.entity.trim().is_empty()
        {
            let key = format!("{}:sump", room.id);
            let running = ha_states
                .get(&sump.entity)
                .and_then(|s| s.as_f64())
                .map(|w| w >= sump.threshold_w)
                .unwrap_or(false);
            if running {
                let since = *self.sump_on_since.entry(key.clone()).or_insert(now);
                let mins = (now - since).num_minutes();
                if mins >= sump.stuck_min as i64 {
                    out.push(ActiveAlert {
                            key,
                            code: "SUMP_STUCK_ON",
                            message: format!(
                                "{}: Sump pump ({}) has drawn power continuously for {} min — check float switch!",
                                room.name, sump.entity, mins
                            ),
                        });
                }
            } else {
                self.sump_on_since.remove(&key);
            }
        }

        // Forgotten manual hold switch (> 45 min)
        for hold_id in &room.hard_stops.hold_switches {
            let key = format!("{}:{}", room.id, hold_id);
            if let Some(&since) = self.hold_since.get(&key) {
                let mins = (now - since).num_minutes();
                if mins >= 45 {
                    out.push(ActiveAlert {
                        key: format!("{key}:long"),
                        code: "HOLD_LONG",
                        message: format!(
                            "{}: Hold switch {} has paused watering for {} min.",
                            room.name, hold_id, mins
                        ),
                    });
                }
            }
        }

        out
    }

    /// Returns true if this alert key should send an outbound push notification right now
    /// (120-minute cooldown per alert key so phones are never spammed).
    pub fn should_push_notify(&mut self, key: &str, now: DateTime<Utc>) -> bool {
        if let Some(&last) = self.last_notified.get(key)
            && (now - last) < Duration::minutes(120)
        {
            return false;
        }
        self.last_notified.insert(key.to_string(), now);
        true
    }
}

/// Read-only primary/backup probe selector. Returns `(reading, used_backup)`.
pub fn resolve_probe(
    primary: Option<&str>,
    backup: Option<&str>,
    min_plausible: f64,
    max_plausible: f64,
    ha_states: &HashMap<String, HaEntityState>,
) -> Option<(f64, bool)> {
    if let Some(eid) = primary.map(str::trim).filter(|s| !s.is_empty())
        && let Some(v) = ha_states.get(eid).and_then(|s| s.as_f64())
        && (min_plausible..=max_plausible).contains(&v)
    {
        return Some((v, false));
    }
    if let Some(eid) = backup.map(str::trim).filter(|s| !s.is_empty())
        && let Some(v) = ha_states.get(eid).and_then(|s| s.as_f64())
        && (min_plausible..=max_plausible).contains(&v)
    {
        return Some((v, true));
    }
    None
}

pub fn read_zone_vwc(
    entity_id: Option<&str>,
    ha_states: &HashMap<String, HaEntityState>,
) -> SensorReading {
    let Some(eid) = entity_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return SensorReading::Unmapped;
    };
    let Some(st) = ha_states.get(eid) else {
        return SensorReading::Offline(format!("{eid} missing in Home Assistant"));
    };
    if !st.is_available() {
        return SensorReading::Offline(format!("{eid} is {}", st.state));
    }
    let Some(val) = st.as_f64() else {
        return SensorReading::Offline(format!("{eid} non-numeric '{}'", st.state));
    };
    if !(VWC_MIN_PLAUSIBLE..=VWC_MAX_PLAUSIBLE).contains(&val) {
        return SensorReading::Offline(format!("{eid} out of range ({val:.1}%)"));
    }
    SensorReading::Live(val)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AlertsOnlyConfig, AthenaStrategy, BandAlertConfig, FloatSwitchConfig, HardStopsConfig,
        HardwareConfig, StagePreset, ZoneConfig,
    };

    fn base_room() -> RoomConfig {
        RoomConfig {
            id: "f2".into(),
            name: "F2".into(),
            enabled: true,
            shadow: false,
            autonomy: crate::model::AutonomyMode::Observe,
            lights_on: "22:00".into(),
            lights_off: "10:00".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Finish),
            hardware: HardwareConfig {
                pump: "switch.veg_main_pump".into(),
                mainline: None,
                max_shot_sec: 900,
                pump_power_sensor: None,
                backup_pump: None,
                sensor_node_restarts: vec![],
                zones: vec![ZoneConfig {
                    id: 1,
                    name: "Row 1".into(),
                    valve: "switch.f2_row1".into(),
                    vwc_sensor: Some("sensor.f2_vwc_1".into()),
                    ec_sensor: None,
                    flow_multiplier: 1.0,
                }],
            },
            hard_stops: HardStopsConfig {
                low_float: Some(FloatSwitchConfig {
                    entity: "binary_sensor.veg_tank_empty_switch".into(),
                    trip_state: "off".into(),
                }),
                leak_sensors: vec!["binary_sensor.f2_leak".into()],
                hold_switches: vec!["input_boolean.nutrient_dosing_active".into()],
            },
            alerts: AlertsOnlyConfig {
                feed_ec: Some(BandAlertConfig {
                    entity: "sensor.f2_ec".into(),
                    min: 2.6,
                    max: 3.5,
                }),
                backup_feed_ec: None,
                feed_ph: None,
                backup_feed_ph: None,
                tank_level_sensor: None,
                sump_power: None,
                notify_service: None,
            },
            chemistry: Default::default(),
        }
    }

    #[test]
    fn low_feed_ec_alerts_but_never_causes_hard_stop() {
        let room = base_room();
        let mut rt = RoomRuntimeState::default();
        let mut mon = SafetyMonitor::default();
        let mut states = HashMap::new();
        states.insert(
            "binary_sensor.veg_tank_empty_switch".into(),
            HaEntityState::mock("on"),
        );
        states.insert("binary_sensor.f2_leak".into(), HaEntityState::mock("off"));
        states.insert(
            "input_boolean.nutrient_dosing_active".into(),
            HaEntityState::mock("off"),
        );
        // Week 9 flush EC = 2.1 (< 2.6 min) AND VWC probe dead:
        states.insert("sensor.f2_ec".into(), HaEntityState::mock("2.1"));
        states.insert("sensor.f2_vwc_1".into(), HaEntityState::mock("unavailable"));

        let now = Utc::now();
        let stop = mon.check_hard_stop(&room, &mut rt, &states, now);
        assert!(
            stop.is_none(),
            "Feed EC or VWC probe must NEVER trigger a hard stop!"
        );

        let alerts = mon.evaluate_alerts(&room, &states, now);
        assert_eq!(alerts.len(), 2);
        assert!(alerts.iter().any(|a| a.code == "FEED_EC"));
        assert!(alerts.iter().any(|a| a.code == "VWC_OFFLINE"));
    }

    #[test]
    fn tripped_low_float_and_leak_trigger_hard_stop() {
        let room = base_room();
        let mut rt = RoomRuntimeState::default();
        let mut mon = SafetyMonitor::default();
        let mut states = HashMap::new();
        states.insert(
            "binary_sensor.veg_tank_empty_switch".into(),
            HaEntityState::mock("off"),
        );
        states.insert("binary_sensor.f2_leak".into(), HaEntityState::mock("off"));

        let stop = mon.check_hard_stop(&room, &mut rt, &states, Utc::now());
        assert!(matches!(
            stop,
            Some(HardStop::HardwareFault { latched: false, .. })
        ));

        // Leak sensor latches until explicitly cleared
        states.insert(
            "binary_sensor.veg_tank_empty_switch".into(),
            HaEntityState::mock("on"),
        );
        states.insert("binary_sensor.f2_leak".into(), HaEntityState::mock("on"));
        let stop2 = mon.check_hard_stop(&room, &mut rt, &states, Utc::now());
        assert!(matches!(
            stop2,
            Some(HardStop::HardwareFault { latched: true, .. })
        ));
        assert!(rt.latched_fault.is_some());
    }

    #[test]
    fn pump_on_without_power_alerts_until_the_pump_is_seen_working() {
        let mut room = base_room();
        room.hardware.pump_power_sensor = Some("sensor.pump_w".into());
        let mut mon = SafetyMonitor::default();
        let start = Utc::now();
        let mut alerted = |sec: i64, pump: &str, watts: &str| {
            let states = [("switch.veg_main_pump", pump), ("sensor.pump_w", watts)]
                .map(|(id, state)| {
                    let st = HaEntityState {
                        entity_id: id.into(),
                        state: state.into(),
                        attributes: serde_json::Value::Null,
                        last_changed: String::new(),
                        last_updated: String::new(),
                    };
                    (id.to_string(), st)
                })
                .into();
            mon.evaluate_alerts(&room, &states, start + Duration::seconds(sec))
                .iter()
                .any(|a| a.code == "PUMP_NO_POWER")
        };
        assert!(!alerted(0, "on", "0"), "the sensor lags the switch");
        assert!(!alerted(5, "on", "558"));
        assert!(!alerted(200, "off", "0"), "off with no power is normal");
        assert!(!alerted(300, "on", "0"));
        assert!(alerted(331, "on", "0"));
        assert!(alerted(500, "off", "0"), "still broken between shots");
        assert!(alerted(600, "on", "unavailable"));
        assert!(!alerted(700, "on", "558"), "seen working");
    }
}
