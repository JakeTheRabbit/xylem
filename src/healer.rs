use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::engine::{SensorReading, VWC_MAX_PLAUSIBLE, VWC_MIN_PLAUSIBLE};
use crate::ha::HaEntityState;
use crate::model::{RoomConfig, RoomRuntimeState};

#[derive(Debug, Clone, Serialize)]
pub struct HealAction {
    pub code: &'static str,
    pub description: String,
    pub command: HealCommand,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum HealCommand {
    /// Turn a switch / input_boolean / valve ON or OFF.
    SetSwitch { entity: String, on: bool },
    /// Trigger a button, input_button, script, or switch ON to start a remediation action.
    TriggerEntity { entity: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct HealStatus {
    /// Current active remediation state shown in the UI (e.g., "Auto-refilling tank (4m / 20m max)").
    pub active_remedy: Option<String>,
    /// True while a short remediation pause is running (e.g., tank refilling or 5m pH mix wait)
    /// so shots wait briefly instead of running the pump dry or pumping unmixed acid.
    pub hold_shots_briefly: Option<String>,
    /// True only if an unrecoverable physical danger remains after bounded self-healing failed.
    pub hard_block: Option<String>,
    /// Outbound actions for the server loop to execute against Home Assistant on this tick.
    pub actions: Vec<HealAction>,
    /// Resolved feed EC (after primary -> backup probe failover).
    pub resolved_feed_ec: Option<(f64, bool)>, // (value, used_backup)
    /// Resolved feed pH (after primary -> backup probe failover).
    pub resolved_feed_ph: Option<(f64, bool)>,
}

#[derive(Debug, Default)]
struct RoomHealMemory {
    refill_started_at: Option<DateTime<Utc>>,
    refill_opened_raw_valve: Option<String>,
    refill_failed_latched: bool,
    hold_on_since: HashMap<String, DateTime<Utc>>,
    ph_doses_this_cycle: u32,
    mix_until: Option<DateTime<Utc>>,
    last_ph_level_bucket: Option<i32>,
    last_node_reboot: HashMap<String, DateTime<Utc>>,
    last_dilute_at: Option<DateTime<Utc>>,
}

/// Autonomous Flight-Computer Self-Healing Engine:
/// `DETECT BLOCKER -> ATTEMPT BOUNDED FIX -> VERIFY FIXED -> WATER (or GRACEFUL DEGRADE)`
#[derive(Debug, Default)]
pub struct SelfHealer {
    rooms: HashMap<String, RoomHealMemory>,
}

impl SelfHealer {
    pub fn reset_room(&mut self, room_id: &str) {
        self.rooms.remove(room_id);
    }

    pub fn evaluate_and_heal(
        &mut self,
        room: &RoomConfig,
        runtime: &mut RoomRuntimeState,
        ha_states: &HashMap<String, HaEntityState>,
        now: DateTime<Utc>,
    ) -> HealStatus {
        let mem = self.rooms.entry(room.id.clone()).or_default();
        let mut actions = Vec::new();
        let mut active_remedy: Option<String> = None;
        let mut hold_shots_briefly: Option<String> = None;
        let mut hard_block: Option<String> = None;

        let heal = &room.self_heal;

        // =========================================================================
        // 1. ZOMBIE HOLD AUTO-CLEAR PLAYBOOK
        //    If a hold switch (e.g. `f2_fill_mode` or `nutrient_dosing_active`) crashes ON
        //    past `zombie_hold_min`, automatically clear it so the room never starves!
        // =========================================================================
        for hold_id in &room.hard_stops.hold_switches {
            let id = hold_id.trim();
            if id.is_empty() {
                continue;
            }
            let is_on = ha_states
                .get(id)
                .map(|s| s.state.eq_ignore_ascii_case("on"))
                .unwrap_or(false);

            if is_on {
                let since = *mem.hold_on_since.entry(id.to_string()).or_insert(now);
                let mins = (now - since).num_minutes();
                if heal.enabled
                    && heal.auto_clear_zombie_holds
                    && mins >= heal.zombie_hold_min.max(5) as i64
                    && mem.refill_started_at.is_none()
                {
                    mem.hold_on_since.remove(id);
                    actions.push(HealAction {
                        code: "HEAL_ZOMBIE_HOLD",
                        description: format!(
                            "Hold switch {id} was stuck ON for {mins}m — auto-cleared zombie hold to prevent plant starvation"
                        ),
                        command: HealCommand::SetSwitch {
                            entity: id.to_string(),
                            on: false,
                        },
                    });
                } else {
                    hold_shots_briefly = Some(format!(
                        "Waiting on active hold {id} ({mins}m / {}m auto-clear)",
                        heal.zombie_hold_min
                    ));
                }
            } else {
                mem.hold_on_since.remove(id);
            }
        }

        // =========================================================================
        // 2. TANK LOW / EMPTY AUTO-REFILL PLAYBOOK
        //    When low-tank float trips: hold pump (don't run dry!), fire `refill_action`,
        //    supervise fill timeout (`max_fill_min`), close raw fill valve when full, and resume!
        // =========================================================================
        let low_float_tripped = room.hard_stops.low_float.as_ref().and_then(|fl| {
            let eid = fl.entity.trim();
            if eid.is_empty() {
                return None;
            }
            match ha_states.get(eid) {
                Some(st) if st.is_available() => {
                    Some(st.state.eq_ignore_ascii_case(&fl.trip_state))
                }
                _ => Some(true), // missing/unavailable float fails closed for pump prime protection
            }
        });

        let full_float_reached = heal
            .full_float_entity
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|eid| ha_states.get(eid))
            .map(|st| st.state.eq_ignore_ascii_case("on"))
            .unwrap_or(false);

        let tank_pct = room
            .alerts
            .tank_level_sensor
            .as_deref()
            .and_then(|eid| ha_states.get(eid))
            .and_then(|s| s.as_f64());

        // Reset pH dose counter when tank refills significantly
        if let Some(pct) = tank_pct {
            let bucket = (pct / 15.0) as i32;
            if let Some(prev_b) = mem.last_ph_level_bucket
                && bucket > prev_b + 1
            {
                mem.ph_doses_this_cycle = 0;
            }
            mem.last_ph_level_bucket = Some(bucket);
        }

        if low_float_tripped == Some(true) {
            if mem.refill_failed_latched {
                hard_block = Some(
                    "Tank empty and bounded auto-refill timed out — inspect water supply / float"
                        .into(),
                );
            } else if heal.enabled
                && let Some(refill_ent) = heal
                    .refill_action
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                if let Some(started) = mem.refill_started_at {
                    let elapsed_min = (now - started).num_minutes();
                    if elapsed_min >= heal.max_fill_min.max(2) as i64 {
                        // Bounded timeout reached -> close raw valve if we opened one & escalate!
                        if let Some(raw_valve) = mem.refill_opened_raw_valve.take() {
                            actions.push(HealAction {
                                code: "HEAL_REFILL_TIMEOUT",
                                description: format!(
                                    "Auto-refill ran {}m without clearing low float — closing {raw_valve} for flood safety",
                                    elapsed_min
                                ),
                                command: HealCommand::SetSwitch {
                                    entity: raw_valve,
                                    on: false,
                                },
                            });
                        }
                        mem.refill_started_at = None;
                        mem.refill_failed_latched = true;
                        runtime.latched_fault = Some(format!(
                            "Auto-refill timed out after {}m — tank float still reads empty",
                            elapsed_min
                        ));
                        hard_block = runtime.latched_fault.clone();
                    } else {
                        let msg = format!(
                            "Self-healing: auto-refilling tank ({}m / {}m max) — queued shots will auto-resume",
                            elapsed_min, heal.max_fill_min
                        );
                        active_remedy = Some(msg.clone());
                        hold_shots_briefly = Some(msg);
                    }
                } else {
                    // Start bounded auto-refill right now!
                    mem.refill_started_at = Some(now);
                    mem.ph_doses_this_cycle = 0;
                    let is_raw_switch =
                        refill_ent.starts_with("switch.") || refill_ent.starts_with("valve.");
                    if is_raw_switch {
                        mem.refill_opened_raw_valve = Some(refill_ent.to_string());
                    }
                    actions.push(HealAction {
                        code: "HEAL_AUTO_REFILL_START",
                        description: format!(
                            "Low tank float tripped — automatically triggered refill ({refill_ent})"
                        ),
                        command: HealCommand::TriggerEntity {
                            entity: refill_ent.to_string(),
                        },
                    });
                    let msg = format!("Self-healing: started tank auto-refill via {refill_ent}");
                    active_remedy = Some(msg.clone());
                    hold_shots_briefly = Some(msg);
                }
            } else {
                hard_block = Some("Low tank float tripped (no auto-refill action mapped)".into());
            }
        } else {
            // Tank float is healthy (water present)!
            mem.refill_failed_latched = false;
            if let Some(started) = mem.refill_started_at {
                let elapsed_min = (now - started).num_minutes();
                // If we opened a raw fill valve, close it once full float trips, tank >= 95%, or 5m past low-float clear
                let should_close = full_float_reached
                    || tank_pct.map(|p| p >= 95.0).unwrap_or(false)
                    || elapsed_min >= 5
                    || elapsed_min >= heal.max_fill_min as i64;
                if let Some(raw_valve) = mem.refill_opened_raw_valve.clone() {
                    if should_close {
                        mem.refill_opened_raw_valve = None;
                        mem.refill_started_at = None;
                        actions.push(HealAction {
                            code: "HEAL_AUTO_REFILL_DONE",
                            description: format!(
                                "Tank refilled — closed fill valve {raw_valve} and resuming irrigation"
                            ),
                            command: HealCommand::SetSwitch {
                                entity: raw_valve,
                                on: false,
                            },
                        });
                    } else {
                        let msg = format!(
                            "Self-healing: topping tank above minimum ({}m elapsed)",
                            elapsed_min
                        );
                        active_remedy = Some(msg.clone());
                        hold_shots_briefly = Some(msg);
                    }
                } else {
                    // Script-based refill cleared the float -> ready to water once any hold_switch clears
                    mem.refill_started_at = None;
                }
            }
        }

        // =========================================================================
        // 3. DUAL-PROBE FAILOVER + CHEMISTRY AUTO-CORRECT & SURVIVAL BAND
        //    - Cross-checks primary vs backup EC/pH probes before trusting a bad reading.
        //    - Fires bounded pH micro-dose + mix wait if mapped (max 2 tries).
        //    - Pulses fresh-water dilution if EC spikes dangerously high.
        //    - NEVER starves plants for mild EC/pH drift inside survival bounds [4.3, 7.8]!
        // =========================================================================
        let resolved_feed_ec = resolve_probe(
            room.alerts.feed_ec.as_ref().map(|b| b.entity.as_str()),
            heal.backup_feed_ec.as_deref(),
            0.05,
            15.0,
            ha_states,
        );
        let resolved_feed_ph = resolve_probe(
            room.alerts.feed_ph.as_ref().map(|b| b.entity.as_str()),
            heal.backup_feed_ph.as_deref(),
            3.0,
            10.5,
            ha_states,
        );

        // If currently waiting for mixing after a pH/dilution micro-dose, hold briefly until mix completes
        if let Some(until) = mem.mix_until {
            if now < until {
                let rem_s = (until - now).num_seconds().max(1);
                let msg =
                    format!("Self-healing: mixing tank after chemistry correction ({rem_s}s left)");
                active_remedy = Some(msg.clone());
                if hold_shots_briefly.is_none() {
                    hold_shots_briefly = Some(msg);
                }
            } else {
                mem.mix_until = None;
            }
        }

        if heal.enabled && mem.mix_until.is_none() && hard_block.is_none() {
            // Check pH auto-correction & toxic spill guard
            if let (Some(ph_cfg), Some((ph_val, _))) = (&room.alerts.feed_ph, resolved_feed_ph) {
                if ph_val > ph_cfg.max
                    && mem.ph_doses_this_cycle < 2
                    && let Some(act) = heal
                        .ph_down_action
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    mem.ph_doses_this_cycle += 1;
                    let wait_m = heal.mix_wait_min.clamp(1, 20) as i64;
                    mem.mix_until = Some(now + Duration::minutes(wait_m));
                    actions.push(HealAction {
                        code: "HEAL_PH_DOWN",
                        description: format!(
                            "Feed pH {ph_val:.2} > {:.2} — fired bounded pH Down dose ({}/2) and mixing for {wait_m}m",
                            ph_cfg.max, mem.ph_doses_this_cycle
                        ),
                        command: HealCommand::TriggerEntity {
                            entity: act.to_string(),
                        },
                    });
                    let msg = format!(
                        "Self-healing: dosed pH Down ({}/2), mixing {wait_m}m",
                        mem.ph_doses_this_cycle
                    );
                    active_remedy = Some(msg.clone());
                    hold_shots_briefly = Some(msg);
                } else if ph_val < ph_cfg.min
                    && mem.ph_doses_this_cycle < 2
                    && let Some(act) = heal
                        .ph_up_action
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    mem.ph_doses_this_cycle += 1;
                    let wait_m = heal.mix_wait_min.clamp(1, 20) as i64;
                    mem.mix_until = Some(now + Duration::minutes(wait_m));
                    actions.push(HealAction {
                        code: "HEAL_PH_UP",
                        description: format!(
                            "Feed pH {ph_val:.2} < {:.2} — fired bounded pH Up dose ({}/2) and mixing for {wait_m}m",
                            ph_cfg.min, mem.ph_doses_this_cycle
                        ),
                        command: HealCommand::TriggerEntity {
                            entity: act.to_string(),
                        },
                    });
                    let msg = format!(
                        "Self-healing: dosed pH Up ({}/2), mixing {wait_m}m",
                        mem.ph_doses_this_cycle
                    );
                    active_remedy = Some(msg.clone());
                    hold_shots_briefly = Some(msg);
                }

                // Toxic spill guard (< 4.3 or > 7.8): protect roots from pure acid/base spill
                if ph_val < heal.toxic_ph_min || ph_val > heal.toxic_ph_max {
                    hard_block = Some(format!(
                        "Toxic feed pH {ph_val:.2} outside safe biological limits [{:.1}, {:.1}] — holding to protect roots",
                        heal.toxic_ph_min, heal.toxic_ph_max
                    ));
                }
            }

            // High-EC salt spike dilution (> 1.5x max, e.g. > 5.2 mS/cm) if raw fresh-water valve available & tank < 90%
            if let (Some(ec_cfg), Some((ec_val, _))) = (&room.alerts.feed_ec, resolved_feed_ec) {
                let danger_ec = (ec_cfg.max * 1.5).max(4.8);
                let can_dilute = tank_pct.map(|p| p < 90.0).unwrap_or(false)
                    && !full_float_reached
                    && mem
                        .last_dilute_at
                        .map(|t| (now - t) >= Duration::minutes(30))
                        .unwrap_or(true);
                if ec_val > danger_ec
                    && can_dilute
                    && let Some(fill_sw) = heal
                        .refill_action
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| s.starts_with("switch.") || s.starts_with("valve."))
                {
                    mem.last_dilute_at = Some(now);
                    actions.push(HealAction {
                        code: "HEAL_EC_DILUTE",
                        description: format!(
                            "Feed EC spike ({ec_val:.2} mS/cm > {danger_ec:.1}) — pulsing fresh water via {fill_sw} to dilute"
                        ),
                        command: HealCommand::TriggerEntity {
                            entity: fill_sw.to_string(),
                        },
                    });
                }
            }
        }

        // =========================================================================
        // 4. OFFLINE SENSOR NODE AUTO-REBOOT PLAYBOOK
        //    If any zone's VWC probe drops offline and `sensor_node_restarts` are mapped,
        //    pulse reboot once (6-hour cooldown per board so it never boot-loops!).
        // =========================================================================
        if heal.enabled && !heal.sensor_node_restarts.is_empty() {
            let any_vwc_offline = room.hardware.zones.iter().any(|z| {
                let Some(eid) = z
                    .vwc_sensor
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return false;
                };
                !ha_states
                    .get(eid)
                    .and_then(|s| s.as_f64())
                    .map(|v| (VWC_MIN_PLAUSIBLE..=VWC_MAX_PLAUSIBLE).contains(&v))
                    .unwrap_or(false)
            });

            if any_vwc_offline {
                for node_ent in &heal.sensor_node_restarts {
                    let id = node_ent.trim();
                    if id.is_empty() {
                        continue;
                    }
                    let cooldown_ok = mem
                        .last_node_reboot
                        .get(id)
                        .map(|t| (now - *t) >= Duration::hours(6))
                        .unwrap_or(true);
                    if cooldown_ok {
                        mem.last_node_reboot.insert(id.to_string(), now);
                        actions.push(HealAction {
                            code: "HEAL_REBOOT_SENSOR_NODE",
                            description: format!(
                                "VWC probe offline — pulsed sensor board restart ({id}) while continuing fallback irrigation"
                            ),
                            command: HealCommand::TriggerEntity {
                                entity: id.to_string(),
                            },
                        });
                    }
                }
            }
        }

        HealStatus {
            active_remedy,
            hold_shots_briefly,
            hard_block,
            actions,
            resolved_feed_ec,
            resolved_feed_ph,
        }
    }
}

/// Cross-checks primary sensor against optional backup sensor; automatically fails over if primary
/// is unavailable or outside physical plausibility bounds.
pub fn resolve_probe(
    primary: Option<&str>,
    backup: Option<&str>,
    plausible_min: f64,
    plausible_max: f64,
    ha_states: &HashMap<String, HaEntityState>,
) -> Option<(f64, bool)> {
    if let Some(p_id) = primary.map(str::trim).filter(|s| !s.is_empty())
        && let Some(val) = ha_states.get(p_id).and_then(|s| s.as_f64())
        && (plausible_min..=plausible_max).contains(&val)
    {
        return Some((val, false));
    }
    if let Some(b_id) = backup.map(str::trim).filter(|s| !s.is_empty())
        && let Some(val) = ha_states.get(b_id).and_then(|s| s.as_f64())
        && (plausible_min..=plausible_max).contains(&val)
    {
        return Some((val, true));
    }
    None
}

/// Resolves a zone's VWC with 3-tier self-healing degradation:
/// Tier 1: Zone's own live VWC probe (or backup probe if comma-separated `sensor.a, sensor.b`!)
/// Tier 2: Peer-row VWC inference from healthy sibling zones in the same room (when `peer_row_vwc_inference` is true)
/// Tier 3: `SensorReading::Offline` -> Engine seamlessly runs deterministic Athena Timed Schedule!
pub fn resolve_zone_vwc_healed(
    room: &RoomConfig,
    zone_id: u32,
    ha_states: &HashMap<String, HaEntityState>,
) -> (SensorReading, Option<String>) {
    let Some(zone) = room.hardware.zones.iter().find(|z| z.id == zone_id) else {
        return (SensorReading::Unmapped, None);
    };
    let Some(raw_spec) = zone
        .vwc_sensor
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (SensorReading::Unmapped, None);
    };

    // Tier 1: Primary (and any comma-separated backup probes on the same row)
    let mut live_vals = Vec::new();
    for part in raw_spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(v) = ha_states.get(part).and_then(|s| s.as_f64())
            && (VWC_MIN_PLAUSIBLE..=VWC_MAX_PLAUSIBLE).contains(&v)
        {
            live_vals.push(v);
        }
    }
    if !live_vals.is_empty() {
        let avg = live_vals.iter().sum::<f64>() / (live_vals.len() as f64);
        return (SensorReading::Live(avg), None);
    }

    // Tier 2: Sibling-row peer VWC inference in the same room!
    if room.self_heal.enabled && room.self_heal.peer_row_vwc_inference {
        let mut peer_vals = Vec::new();
        for sib in &room.hardware.zones {
            if sib.id == zone_id {
                continue;
            }
            if let Some(spec) = sib.vwc_sensor.as_deref() {
                for part in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                    if let Some(v) = ha_states.get(part).and_then(|s| s.as_f64())
                        && (VWC_MIN_PLAUSIBLE..=VWC_MAX_PLAUSIBLE).contains(&v)
                    {
                        peer_vals.push(v);
                    }
                }
            }
        }
        if !peer_vals.is_empty() {
            let peer_avg = peer_vals.iter().sum::<f64>() / (peer_vals.len() as f64);
            return (
                SensorReading::Live(peer_avg),
                Some(format!(
                    "{} probe offline — steering from sibling rows ({peer_avg:.1}% peer avg)",
                    zone.name
                )),
            );
        }
    }

    // Tier 3: All probes in room offline -> Engine runs deterministic Timed P1/P2 schedule
    (
        SensorReading::Offline(format!("{raw_spec} unavailable")),
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        AlertsOnlyConfig, AthenaStrategy, BandAlertConfig, FloatSwitchConfig, HardStopsConfig,
        HardwareConfig, SelfHealConfig, StagePreset, ZoneConfig,
    };

    fn test_room() -> RoomConfig {
        RoomConfig {
            id: "f2".into(),
            name: "F2".into(),
            enabled: true,
            shadow: false,
            lights_on: "22:00".into(),
            lights_off: "10:00".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Bulk),
            hardware: HardwareConfig {
                pump: "switch.veg_main_pump".into(),
                mainline: None,
                max_shot_sec: 900,
                zones: vec![
                    ZoneConfig {
                        id: 1,
                        name: "Row 1".into(),
                        valve: "switch.f2_row1".into(),
                        vwc_sensor: Some("sensor.vwc_1".into()),
                        ec_sensor: None,
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 2,
                        name: "Row 2".into(),
                        valve: "switch.f2_row2".into(),
                        vwc_sensor: Some("sensor.vwc_2".into()),
                        ec_sensor: None,
                        flow_multiplier: 1.0,
                    },
                ],
            },
            hard_stops: HardStopsConfig {
                low_float: Some(FloatSwitchConfig {
                    entity: "binary_sensor.low_float".into(),
                    trip_state: "off".into(),
                }),
                leak_sensors: vec![],
                hold_switches: vec!["input_boolean.dosing_hold".into()],
            },
            alerts: AlertsOnlyConfig {
                feed_ec: Some(BandAlertConfig {
                    entity: "sensor.ec_primary".into(),
                    min: 2.0,
                    max: 3.5,
                }),
                feed_ph: Some(BandAlertConfig {
                    entity: "sensor.ph_primary".into(),
                    min: 5.6,
                    max: 6.4,
                }),
                tank_level_sensor: Some("sensor.tank_pct".into()),
                sump_power: None,
                notify_service: None,
            },
            self_heal: SelfHealConfig {
                enabled: true,
                refill_action: Some("script/refill_tank".into()),
                full_float_entity: None,
                max_fill_min: 20,
                auto_clear_zombie_holds: true,
                zombie_hold_min: 30,
                backup_feed_ec: Some("sensor.ec_backup".into()),
                backup_feed_ph: Some("sensor.ph_backup".into()),
                ph_down_action: Some("script/dose_ph_down".into()),
                ph_up_action: None,
                mix_wait_min: 5,
                toxic_ph_min: 4.3,
                toxic_ph_max: 7.8,
                peer_row_vwc_inference: true,
                sensor_node_restarts: vec!["button.esphome_row2_restart".into()],
                pump_power_sensor: None,
                backup_pump: None,
            },
            chemistry: Default::default(),
        }
    }

    #[test]
    fn empty_tank_triggers_auto_refill_and_resumes_when_float_clears() {
        let room = test_room();
        let mut rt = RoomRuntimeState::default();
        let mut healer = SelfHealer::default();
        let mut states = HashMap::new();
        states.insert("binary_sensor.low_float".into(), HaEntityState::mock("off"));
        states.insert("sensor.vwc_1".into(), HaEntityState::mock("52.0"));
        states.insert("sensor.vwc_2".into(), HaEntityState::mock("51.0"));

        let t0 = Utc::now();
        let res = healer.evaluate_and_heal(&room, &mut rt, &states, t0);
        assert!(
            res.hard_block.is_none(),
            "Must auto-refill instead of hard-locking!"
        );
        assert!(res.hold_shots_briefly.is_some());
        assert_eq!(res.actions.len(), 1);
        assert_eq!(res.actions[0].code, "HEAL_AUTO_REFILL_START");

        // 8 minutes later float returns to ON -> shots immediately unblocked!
        states.insert("binary_sensor.low_float".into(), HaEntityState::mock("on"));
        let res2 = healer.evaluate_and_heal(&room, &mut rt, &states, t0 + Duration::minutes(8));
        assert!(res2.hard_block.is_none());
        assert!(res2.hold_shots_briefly.is_none());
    }

    #[test]
    fn zombie_hold_is_automatically_turned_off_after_timeout() {
        let room = test_room();
        let mut rt = RoomRuntimeState::default();
        let mut healer = SelfHealer::default();
        let mut states = HashMap::new();
        states.insert("binary_sensor.low_float".into(), HaEntityState::mock("on"));
        states.insert(
            "input_boolean.dosing_hold".into(),
            HaEntityState::mock("on"),
        );

        let t0 = Utc::now();
        let r1 = healer.evaluate_and_heal(&room, &mut rt, &states, t0);
        assert!(r1.hold_shots_briefly.is_some());

        // 35 minutes later, hold is still stuck ON -> auto-clears zombie hold!
        let r2 = healer.evaluate_and_heal(&room, &mut rt, &states, t0 + Duration::minutes(35));
        assert!(r2.actions.iter().any(|a| a.code == "HEAL_ZOMBIE_HOLD"));
        assert!(r2.hold_shots_briefly.is_none());
    }

    #[test]
    fn dead_row_probe_steers_from_sibling_row_and_reboots_esphome_once() {
        let room = test_room();
        let mut rt = RoomRuntimeState::default();
        let mut healer = SelfHealer::default();
        let mut states = HashMap::new();
        states.insert("binary_sensor.low_float".into(), HaEntityState::mock("on"));
        states.insert("sensor.vwc_1".into(), HaEntityState::mock("54.0"));
        states.insert("sensor.vwc_2".into(), HaEntityState::mock("unavailable"));

        let (reading, note) = resolve_zone_vwc_healed(&room, 2, &states);
        assert_eq!(reading, SensorReading::Live(54.0));
        assert!(note.unwrap().contains("sibling rows"));

        let res = healer.evaluate_and_heal(&room, &mut rt, &states, Utc::now());
        assert!(
            res.actions
                .iter()
                .any(|a| a.code == "HEAL_REBOOT_SENSOR_NODE")
        );
    }

    #[test]
    fn backup_ph_probe_failover_and_bounded_ph_down_dose() {
        let room = test_room();
        let mut rt = RoomRuntimeState::default();
        let mut healer = SelfHealer::default();
        let mut states = HashMap::new();
        states.insert("binary_sensor.low_float".into(), HaEntityState::mock("on"));
        // Primary pH probe dead, backup pH probe reads 6.7 (> 6.4 max)
        states.insert(
            "sensor.ph_primary".into(),
            HaEntityState::mock("unavailable"),
        );
        states.insert("sensor.ph_backup".into(), HaEntityState::mock("6.7"));

        let res = healer.evaluate_and_heal(&room, &mut rt, &states, Utc::now());
        assert_eq!(res.resolved_feed_ph, Some((6.7, true)));
        assert!(res.actions.iter().any(|a| a.code == "HEAL_PH_DOWN"));
        assert!(res.hard_block.is_none());
    }
}
