use std::collections::HashMap;
use std::time::Duration;

use anyhow::{Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{info, warn};

use crate::actuator::Actuator;
use crate::ha::{HaBackend, HaEntityState};
use crate::model::{
    AlertsOnlyConfig, AthenaStrategy, AutonomyMode, BandAlertConfig, FloatSwitchConfig,
    HardStopsConfig, HardwareConfig, PeriPumpConfig, PumpRole, RoomConfig, StagePreset,
    SumpAlertConfig, TankChemistryConfig, ZoneConfig,
};

pub const MAX_DAILY_PH_DOSE_ML: f64 = 150.0;
pub const MAX_DAILY_MACRO_DOSE_ML: f64 = 2500.0;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveChemistryJob {
    pub room_id: String,
    pub kind: String,
    pub summary: String,
    pub step: String,
    pub started_at: DateTime<Utc>,
    pub elapsed_s: f64,
    pub total_est_s: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoseExecutionReport {
    pub pump_id: String,
    pub pump_name: String,
    pub ml_dosed: f64,
    pub ph_before: Option<f64>,
    pub ph_after: Option<f64>,
    pub ec_before: Option<f64>,
    pub ec_after: Option<f64>,
    pub watts_confirmed: Option<f64>,
    pub shadow: bool,
    pub summary: String,
}

pub struct ChemistryEngine {
    active_jobs: RwLock<HashMap<String, ActiveChemistryJob>>,
    pub settle_delay: Duration,
}

impl ChemistryEngine {
    pub fn new() -> Self {
        Self {
            active_jobs: RwLock::new(HashMap::new()),
            settle_delay: Duration::from_millis(500),
        }
    }

    pub async fn active_job(&self, room_id: &str) -> Option<ActiveChemistryJob> {
        self.active_jobs.read().await.get(room_id).cloned()
    }

    pub async fn is_busy(&self, room_id: &str) -> bool {
        self.active_jobs.read().await.contains_key(room_id)
    }

    /// Compiled physics-guarded peristaltic dose primitive shared by the Frontier Brain and manual rack controls.
    /// Enforces single-dose caps, daily budget caps, low-float protection, closed irrigation valves,
    /// recirculation pump watt verification, and restores the previous ESPHome batch dose number.
    #[allow(clippy::too_many_arguments)]
    pub async fn dose_pump_with_recirc(
        &self,
        ha: &dyn HaBackend,
        actuator: &Actuator,
        room: &RoomConfig,
        pump_id: &str,
        ml: f64,
        already_dosed_today_ml: f64,
        use_recirc: bool,
        shadow: bool,
        mix_sec_override: Option<f64>,
    ) -> Result<DoseExecutionReport> {
        let Some(pump) = room
            .chemistry
            .pumps
            .iter()
            .find(|p| p.id == pump_id)
            .cloned()
        else {
            bail!(
                "Peristaltic pump '{pump_id}' not found in room '{}'",
                room.id
            );
        };

        let is_ph = matches!(pump.role, PumpRole::BalancePhUp | PumpRole::PhDown);
        let single_cap = if is_ph {
            room.chemistry.max_ph_dose_ml.clamp(5.0, 60.0)
        } else {
            room.chemistry.max_macro_dose_ml.clamp(25.0, 1500.0)
        };
        let daily_cap = if is_ph {
            MAX_DAILY_PH_DOSE_ML
        } else {
            MAX_DAILY_MACRO_DOSE_ML
        };

        if !ml.is_finite() || ml < 0.5 {
            bail!("Dose volume must be at least 0.5 mL (requested {ml})");
        }
        if ml > single_cap {
            bail!(
                "Single-dose fuse rejected {ml:.1} mL for {} (cap: {single_cap:.1} mL)",
                pump.name
            );
        }
        if already_dosed_today_ml + ml > daily_cap {
            bail!(
                "Daily budget fuse rejected {ml:.1} mL for {} (already dosed {already_dosed_today_ml:.1} / {daily_cap:.1} mL today)",
                pump.name
            );
        }

        if shadow {
            let summary = format!(
                "[Shadow] Would dose {ml:.1} mL of {} in {}{}",
                pump.name,
                room.name,
                if use_recirc {
                    format!(" with {}m recirc mix", room.chemistry.mix_minutes)
                } else {
                    String::new()
                }
            );
            info!(room = %room.id, pump = %pump.id, ml, "{summary}");
            return Ok(DoseExecutionReport {
                pump_id: pump.id,
                pump_name: pump.name,
                ml_dosed: ml,
                ph_before: None,
                ph_after: None,
                ec_before: None,
                ec_after: None,
                watts_confirmed: None,
                shadow: true,
                summary,
            });
        }

        // Never dose concentrates when a physical low-tank float is tripped
        if let Some(fl) = &room.hard_stops.low_float
            && !fl.entity.trim().is_empty()
            && let Some(st) = ha.read_entity(&fl.entity).await.ok().flatten()
            && st.is_available()
            && st.state.eq_ignore_ascii_case(&fl.trip_state)
        {
            bail!(
                "Low tank float ({}) reads '{}' — refusing to dose concentrates into empty tank",
                fl.entity,
                st.state
            );
        }

        let chem = &room.chemistry;
        let ph_ent = room.alerts.feed_ph.as_ref().map(|b| b.entity.as_str());
        let ec_ent = room.alerts.feed_ec.as_ref().map(|b| b.entity.as_str());
        let mix_pump = chem
            .mix_pump
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if !use_recirc || mix_pump.is_none() {
            let ph_before = Self::read_probe(ha, ph_ent).await;
            let ec_before = Self::read_probe(ha, ec_ent).await;
            Self::dose_peri_pump(ha, &pump, ml, self.settle_delay).await?;
            let ph_after = Self::read_probe(ha, ph_ent).await;
            let ec_after = Self::read_probe(ha, ec_ent).await;
            return Ok(DoseExecutionReport {
                pump_id: pump.id,
                pump_name: pump.name.clone(),
                ml_dosed: ml,
                ph_before,
                ph_after,
                ec_before,
                ec_after,
                watts_confirmed: None,
                shadow: false,
                summary: format!(
                    "Dosed {ml:.1} mL of {} in {} (no recirc)",
                    pump.name, room.name
                ),
            });
        }

        let mix_pump_id = mix_pump.unwrap();
        let _pump_guard = actuator.lock_pump(mix_pump_id).await;
        let mix_sec = mix_sec_override
            .unwrap_or((chem.mix_minutes.max(1) as f64) * 60.0)
            .max(0.01);

        self.active_jobs.write().await.insert(
            room.id.clone(),
            ActiveChemistryJob {
                room_id: room.id.clone(),
                kind: if is_ph { "ph_dose" } else { "macro_dose" }.into(),
                summary: format!("Dosing {ml:.1} mL {}", pump.name),
                step: "Closing irrigation valves & starting recirculation".into(),
                started_at: Utc::now(),
                elapsed_s: 0.0,
                total_est_s: mix_sec + 5.0,
            },
        );

        let result = async {
            // 1. Close mainline & all row valves so recirc never pumps concentrate onto roots
            if let Some(ml_v) = room
                .hardware
                .mainline
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                let _ = ha.set_switch(ml_v, false).await;
            }
            for z in &room.hardware.zones {
                let _ = ha.set_switch(&z.valve, false).await;
            }
            if let Some(mv) = chem.mix_valve.as_deref().filter(|s| !s.trim().is_empty()) {
                ha.set_switch(mv, true).await?;
                tokio::time::sleep(self.settle_delay).await;
            }

            // 2. Start recirculation pump and enforce watt interlock
            ha.set_switch(mix_pump_id, true).await?;
            tokio::time::sleep(self.settle_delay).await;

            let mut watts_confirmed = None;
            if let Some(pwr_id) = chem
                .mix_power_sensor
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && chem.mix_min_watts > 0.0
            {
                let w = Self::read_probe(ha, Some(pwr_id)).await.unwrap_or(0.0);
                if w < chem.mix_min_watts {
                    self.stop_recirc(ha, chem, mix_pump_id).await;
                    warn!(
                        room = %room.id,
                        watts = w,
                        min_w = chem.mix_min_watts,
                        "Circulation interlock aborted dose"
                    );
                    bail!(
                        "Circulation interlock failed: pump drawing {w:.1}W < {:.1}W min — no chemicals injected",
                        chem.mix_min_watts
                    );
                }
                watts_confirmed = Some(w);
            }

            // 3. Snapshot probes before dosing
            let ph_before = Self::read_probe(ha, ph_ent).await;
            let ec_before = Self::read_probe(ha, ec_ent).await;

            self.update_step(
                &room.id,
                &format!("Injecting {ml:.1} mL {}", pump.name),
            )
            .await;

            if let Err(e) = Self::dose_peri_pump(ha, &pump, ml, self.settle_delay).await {
                self.stop_recirc(ha, chem, mix_pump_id).await;
                return Err(e);
            }

            // 4. Mix tank before reading post-dose probes
            let started = std::time::Instant::now();
            self.update_step(
                &room.id,
                &format!("Recirculating tank ({:.0}s)", mix_sec),
            )
            .await;
            while started.elapsed().as_secs_f64() < mix_sec {
                if let Some(job) = self.active_jobs.write().await.get_mut(&room.id) {
                    job.elapsed_s = started.elapsed().as_secs_f64();
                }
                let rem = (mix_sec - started.elapsed().as_secs_f64()).max(0.005);
                tokio::time::sleep(Duration::from_secs_f64(rem.min(0.5))).await;
            }

            self.stop_recirc(ha, chem, mix_pump_id).await;
            let ph_after = Self::read_probe(ha, ph_ent).await;
            let ec_after = Self::read_probe(ha, ec_ent).await;

            let summary = format!(
                "Dosed {ml:.1} mL {} + {:.0}s recirc{} (pH {} → {}, EC {} → {})",
                pump.name,
                mix_sec,
                watts_confirmed
                    .map(|w| format!(" @ {w:.0}W"))
                    .unwrap_or_default(),
                fmt_opt(ph_before),
                fmt_opt(ph_after),
                fmt_opt(ec_before),
                fmt_opt(ec_after),
            );
            Ok(DoseExecutionReport {
                pump_id: pump.id,
                pump_name: pump.name,
                ml_dosed: ml,
                ph_before,
                ph_after,
                ec_before,
                ec_after,
                watts_confirmed,
                shadow: false,
                summary,
            })
        }
        .await;

        self.active_jobs.write().await.remove(&room.id);
        result
    }

    /// Doses a single peristaltic pump by exact `ml`:
    /// - If `volume_entity` (`number.*`) is present: saves previous number, sets `ml`, ensures `power_entity` ON,
    ///   presses `start_entity` (`button.*`), waits for run time, and restores previous `number.*`!
    /// - Otherwise if `start_entity` is a `switch.*`: runs timed pulse `ml / (flow_ml_min / 60)`.
    pub async fn dose_peri_pump(
        ha: &dyn HaBackend,
        pump: &PeriPumpConfig,
        ml: f64,
        settle: Duration,
    ) -> Result<()> {
        if let Some(pwr) = pump.power_entity.as_deref().filter(|s| !s.is_empty()) {
            ha.set_switch(pwr, true).await?;
        }
        let flow_ml_s = (pump.flow_ml_min.max(5.0)) / 60.0;
        let est_run_s = (ml / flow_ml_s).clamp(0.05, 600.0);

        if let Some(vol_ent) = pump.volume_entity.as_deref().filter(|s| !s.is_empty()) {
            let prev_vol = ha
                .read_entity(vol_ent)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.as_f64());
            ha.set_number(vol_ent, ml).await?;
            tokio::time::sleep(settle).await;
            ha.trigger_entity(&pump.start_entity).await?;
            tokio::time::sleep(Duration::from_secs_f64(est_run_s).min(settle * 4)).await;
            if let Some(prev) = prev_vol {
                let _ = ha.set_number(vol_ent, prev).await;
            }
        } else if pump.start_entity.starts_with("switch.") {
            ha.set_switch(&pump.start_entity, true).await?;
            tokio::time::sleep(Duration::from_secs_f64(est_run_s)).await;
            ha.set_switch(&pump.start_entity, false).await?;
        } else {
            ha.trigger_entity(&pump.start_entity).await?;
        }
        Ok(())
    }

    async fn stop_recirc(&self, ha: &dyn HaBackend, chem: &TankChemistryConfig, mix_pump: &str) {
        let _ = ha.set_switch(mix_pump, false).await;
        tokio::time::sleep(self.settle_delay / 2).await;
        if let Some(mv) = chem.mix_valve.as_deref().filter(|s| !s.trim().is_empty()) {
            let _ = ha.set_switch(mv, false).await;
        }
    }

    async fn update_step(&self, room_id: &str, step: &str) {
        if let Some(job) = self.active_jobs.write().await.get_mut(room_id) {
            job.step = step.to_string();
        }
    }

    async fn read_probe(ha: &dyn HaBackend, entity: Option<&str>) -> Option<f64> {
        let eid = entity?.trim();
        if eid.is_empty() {
            return None;
        }
        ha.read_entity(eid).await.ok().flatten()?.as_f64()
    }
}

fn fmt_opt(v: Option<f64>) -> String {
    v.map(|n| format!("{n:.2}")).unwrap_or_else(|| "—".into())
}

/// 1-Click Auto-Discovery: inspects live Home Assistant `/states` and builds complete RoomConfigs
/// for F2 and F1 defaulting safely to `shadow: true` and `autonomy: AutonomyMode::Observe`.
pub fn auto_discover_rooms_from_ha(states: &HashMap<String, HaEntityState>) -> Vec<RoomConfig> {
    let mut out = Vec::new();

    if states.contains_key("switch.f2_row1") || states.contains_key("switch.veg_main_pump") {
        out.push(RoomConfig {
            id: "f2".into(),
            name: "Flower 2".into(),
            enabled: true,
            shadow: true,
            autonomy: AutonomyMode::Observe,
            lights_on: "22:00".into(),
            lights_off: "10:00".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Finish),
            hardware: HardwareConfig {
                pump: "switch.veg_main_pump".into(),
                mainline: Some("switch.espoe_irrigation_relay_2_3".into()),
                max_shot_sec: 900,
                pump_power_sensor: Some("sensor.f1_veg_main_pump_power".into()),
                backup_pump: None,
                sensor_node_restarts: vec![],
                zones: vec![
                    ZoneConfig {
                        id: 1,
                        name: "Row 1".into(),
                        valve: "switch.f2_row1".into(),
                        vwc_sensor: Some("sensor.crop_steering_zone_1_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_zone_1_ec".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 2,
                        name: "Row 2".into(),
                        valve: "switch.f2_row2".into(),
                        vwc_sensor: Some("sensor.crop_steering_zone_2_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_zone_2_ec".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 3,
                        name: "Row 3".into(),
                        valve: "switch.f2_row3".into(),
                        vwc_sensor: Some("sensor.crop_steering_zone_3_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_zone_3_ec".into()),
                        flow_multiplier: 1.0,
                    },
                ],
            },
            hard_stops: HardStopsConfig {
                low_float: Some(FloatSwitchConfig {
                    entity: "binary_sensor.veg_tank_empty_switch".into(),
                    trip_state: "off".into(),
                }),
                leak_sensors: vec![],
                hold_switches: vec!["input_boolean.nutrient_dosing_active".into()],
            },
            alerts: AlertsOnlyConfig {
                feed_ec: Some(BandAlertConfig {
                    entity: "sensor.bluelab_guardian_f2_ec".into(),
                    min: 1.8,
                    max: 3.4,
                }),
                backup_feed_ec: None,
                feed_ph: Some(BandAlertConfig {
                    entity: "sensor.f2_feed_ph".into(),
                    min: 5.8,
                    max: 6.2,
                }),
                backup_feed_ph: Some("sensor.bluelab_guardian_f2_ph".into()),
                tank_level_sensor: Some("sensor.f2_tank_level".into()),
                sump_power: Some(SumpAlertConfig {
                    entity: "sensor.f2_sump_pump_power".into(),
                    threshold_w: 20.0,
                    stuck_min: 30,
                }),
                notify_service: Some("script/crop_steering_push".into()),
            },
            chemistry: TankChemistryConfig {
                tank_size_l: 200.0,
                mix_pump: Some("switch.veg_main_pump".into()),
                mix_valve: Some("switch.espoe_irrigation_relay_2_1".into()),
                mix_power_sensor: Some("sensor.veg_main_pump_power".into()),
                mix_min_watts: 150.0,
                mix_minutes: 4,
                target_ph_min: 5.8,
                target_ph_max: 6.2,
                max_ph_dose_ml: 35.0,
                max_macro_dose_ml: 500.0,
                target_ec_min: 1.8,
                target_ec_max: 3.3,
                refill_action: Some("script/veg_batch_tank_dose_v2_resilient".into()),
                fill_valve: Some("switch.espoe_irrigation_relay_2_2".into()),
                full_sensor: Some("binary_sensor.veg_tank_full_float_tank_level_full".into()),
                full_state: "on".into(),
                pumps: vec![
                    PeriPumpConfig {
                        id: "balance".into(),
                        name: "Athena Balance (pH Up)".into(),
                        role: PumpRole::BalancePhUp,
                        volume_entity: Some(
                            "number.espoe_peristaltic_pumps_balance_dose_amount".into(),
                        ),
                        start_entity: "button.espoe_peristaltic_pumps_balance_dose_now".into(),
                        power_entity: Some(
                            "switch.espoe_peristaltic_pumps_balance_pump_power".into(),
                        ),
                        flow_ml_min: 120.0,
                        batch_ml: 300.0,
                        stock_capacity_ml: 50_000.0,
                        stock_remaining_ml: 34_500.0,
                    },
                    PeriPumpConfig {
                        id: "core".into(),
                        name: "Athena Core".into(),
                        role: PumpRole::Core,
                        volume_entity: Some(
                            "number.espoe_peristaltic_pumps_core_dose_amount".into(),
                        ),
                        start_entity: "button.espoe_peristaltic_pumps_core_dose_now".into(),
                        power_entity: Some("switch.espoe_peristaltic_pumps_core_pump_power".into()),
                        flow_ml_min: 140.0,
                        batch_ml: 1080.0,
                        stock_capacity_ml: 50_000.0,
                        stock_remaining_ml: 28_000.0,
                    },
                    PeriPumpConfig {
                        id: "bloom".into(),
                        name: "Athena Bloom".into(),
                        role: PumpRole::Bloom,
                        volume_entity: Some(
                            "number.espoe_peristaltic_pumps_bloom_dose_amount".into(),
                        ),
                        start_entity: "button.espoe_peristaltic_pumps_bloom_dose_now".into(),
                        power_entity: Some(
                            "switch.espoe_peristaltic_pumps_bloom_pump_power".into(),
                        ),
                        flow_ml_min: 140.0,
                        batch_ml: 1800.0,
                        stock_capacity_ml: 50_000.0,
                        stock_remaining_ml: 31_200.0,
                    },
                    PeriPumpConfig {
                        id: "cleanse".into(),
                        name: "Athena Cleanse".into(),
                        role: PumpRole::Cleanse,
                        volume_entity: Some(
                            "number.espoe_peristaltic_pumps_cleanse_dose_amount".into(),
                        ),
                        start_entity: "button.espoe_peristaltic_pumps_cleanse_dose_now".into(),
                        power_entity: Some(
                            "switch.espoe_peristaltic_pumps_cleanse_pump_power".into(),
                        ),
                        flow_ml_min: 110.0,
                        batch_ml: 200.0,
                        stock_capacity_ml: 50_000.0,
                        stock_remaining_ml: 41_000.0,
                    },
                ],
            },
        });
    }

    if states.contains_key("switch.f1_irrigation_pump_master_switch") {
        out.push(RoomConfig {
            id: "f1".into(),
            name: "Flower 1".into(),
            enabled: true,
            shadow: true,
            autonomy: AutonomyMode::Observe,
            lights_on: "19:30".into(),
            lights_off: "07:30".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Bulk),
            hardware: HardwareConfig {
                pump: "switch.f1_irrigation_pump_master_switch".into(),
                mainline: Some("switch.espoe_irrigation_relay_1_2".into()),
                max_shot_sec: 900,
                pump_power_sensor: Some("sensor.pump_power_switch_power".into()),
                backup_pump: None,
                sensor_node_restarts: vec![],
                zones: vec![
                    ZoneConfig {
                        id: 1,
                        name: "Row 1".into(),
                        valve: "switch.f1_irrigation_relays_relay_1".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_vwc_zone_1".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_ec_zone_1".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 2,
                        name: "Row 2".into(),
                        valve: "switch.f1_irrigation_relays_relay_3".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_vwc_zone_2".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_ec_zone_2".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 3,
                        name: "Row 3".into(),
                        valve: "switch.f1_irrigation_relays_relay_2".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_vwc_zone_3".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_ec_zone_3".into()),
                        flow_multiplier: 1.0,
                    },
                ],
            },
            hard_stops: HardStopsConfig {
                low_float: None,
                leak_sensors: vec![],
                hold_switches: vec![
                    "input_boolean.f1_batch_tank_nutrients_injecting_active".into(),
                ],
            },
            alerts: AlertsOnlyConfig {
                feed_ec: Some(BandAlertConfig {
                    entity: "sensor.f1_guardian_feed_ec".into(),
                    min: 2.2,
                    max: 3.4,
                }),
                backup_feed_ec: Some("sensor.f1_guardian_ec".into()),
                feed_ph: Some(BandAlertConfig {
                    entity: "sensor.f1_guardian_feed_ph".into(),
                    min: 5.8,
                    max: 6.2,
                }),
                backup_feed_ph: Some("sensor.f1_guardian_ph".into()),
                tank_level_sensor: Some("sensor.f1_tank_level".into()),
                sump_power: Some(SumpAlertConfig {
                    entity: "sensor.f1_sump_pump_power".into(),
                    threshold_w: 20.0,
                    stuck_min: 30,
                }),
                notify_service: Some("script/crop_steering_push".into()),
            },
            chemistry: TankChemistryConfig {
                tank_size_l: 200.0,
                mix_pump: Some("switch.f1_irrigation_pump_master_switch".into()),
                mix_valve: Some("switch.espoe_irrigation_relay_2_4".into()),
                mix_power_sensor: Some("sensor.pump_power_switch_power".into()),
                mix_min_watts: 100.0,
                mix_minutes: 3,
                target_ph_min: 5.8,
                target_ph_max: 6.2,
                max_ph_dose_ml: 35.0,
                max_macro_dose_ml: 500.0,
                target_ec_min: 2.4,
                target_ec_max: 3.2,
                refill_action: Some("switch.espoe_irrigation_relay_1_4".into()),
                fill_valve: Some("switch.espoe_irrigation_relay_1_4".into()),
                full_sensor: None,
                full_state: "on".into(),
                pumps: vec![
                    PeriPumpConfig {
                        id: "balance".into(),
                        name: "Athena Balance (pH Up)".into(),
                        role: PumpRole::BalancePhUp,
                        volume_entity: Some("number.f1_tank_doser_motor_3_dose_volume".into()),
                        start_entity: "button.f1_tank_doser_motor_3_dose_start".into(),
                        power_entity: Some("switch.f1_tank_doser_motor_3_power".into()),
                        flow_ml_min: 120.0,
                        batch_ml: 180.0,
                        stock_capacity_ml: 18_000.0,
                        stock_remaining_ml: 14_200.0,
                    },
                    PeriPumpConfig {
                        id: "core".into(),
                        name: "Athena Core".into(),
                        role: PumpRole::Core,
                        volume_entity: Some("number.f1_tank_doser_motor_5_dose_volume".into()),
                        start_entity: "button.f1_tank_doser_motor_5_dose_start".into(),
                        power_entity: Some("switch.f1_tank_doser_motor_5_power".into()),
                        flow_ml_min: 140.0,
                        batch_ml: 1080.0,
                        stock_capacity_ml: 20_000.0,
                        stock_remaining_ml: 16_000.0,
                    },
                    PeriPumpConfig {
                        id: "bloom".into(),
                        name: "Athena Bloom".into(),
                        role: PumpRole::Bloom,
                        volume_entity: Some("number.f1_tank_doser_motor_6_dose_volume".into()),
                        start_entity: "button.f1_tank_doser_motor_6_dose_start".into(),
                        power_entity: Some("switch.f1_tank_doser_motor_6_power".into()),
                        flow_ml_min: 140.0,
                        batch_ml: 1800.0,
                        stock_capacity_ml: 20_000.0,
                        stock_remaining_ml: 16_200.0,
                    },
                    PeriPumpConfig {
                        id: "fade".into(),
                        name: "Athena Fade".into(),
                        role: PumpRole::Fade,
                        volume_entity: Some("number.f1_tank_doser_motor_4_dose_volume".into()),
                        start_entity: "button.f1_tank_doser_motor_4_dose_start".into(),
                        power_entity: Some("switch.f1_tank_doser_motor_4_power".into()),
                        flow_ml_min: 130.0,
                        batch_ml: 0.0,
                        stock_capacity_ml: 5_000.0,
                        stock_remaining_ml: 5_000.0,
                    },
                    PeriPumpConfig {
                        id: "cleanse".into(),
                        name: "Athena Cleanse".into(),
                        role: PumpRole::Cleanse,
                        volume_entity: Some("number.f1_tank_doser_motor_2_dose_volume".into()),
                        start_entity: "button.f1_tank_doser_motor_2_dose_start".into(),
                        power_entity: Some("switch.f1_tank_doser_motor_2_power".into()),
                        flow_ml_min: 110.0,
                        batch_ml: 200.0,
                        stock_capacity_ml: 5_000.0,
                        stock_remaining_ml: 3_800.0,
                    },
                ],
            },
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ha::DemoHaClient;

    #[tokio::test]
    async fn dose_pump_with_recirc_enforces_recirc_and_restores_batch_number() {
        let demo = DemoHaClient::new_seeded();
        demo.states
            .write()
            .await
            .get_mut("sensor.f2_feed_ph")
            .unwrap()
            .state = "5.35".into();

        let mut room = crate::seed_demo_room();
        room.shadow = false;

        let mut chem_eng = ChemistryEngine::new();
        chem_eng.settle_delay = Duration::from_millis(5);

        let act = Actuator::new();
        let report = chem_eng
            .dose_pump_with_recirc(
                &demo,
                &act,
                &room,
                "balance",
                22.0,
                0.0,
                true,
                false,
                Some(0.03),
            )
            .await
            .expect("Balance dose with healthy recirc should succeed");

        assert!(!report.shadow);
        assert_eq!(report.ml_dosed, 22.0);
        assert_eq!(report.watts_confirmed, Some(245.0));
        assert_eq!(
            demo.read_entity("switch.f2_recirc_valve")
                .await
                .unwrap()
                .unwrap()
                .state,
            "off"
        );
        assert_eq!(
            demo.read_entity("switch.f2_main_pump")
                .await
                .unwrap()
                .unwrap()
                .state,
            "off"
        );
        assert_eq!(
            demo.read_entity("number.f2_peri_balance_ml")
                .await
                .unwrap()
                .unwrap()
                .state,
            "300.0"
        );
    }

    #[tokio::test]
    async fn zero_circulation_watts_aborts_before_injecting_chemicals() {
        let demo = DemoHaClient::new_seeded();
        demo.states
            .write()
            .await
            .get_mut("sensor.f2_pump_power")
            .unwrap()
            .state = "0.2".into();

        let mut room = crate::seed_demo_room();
        room.shadow = false;

        let mut chem_eng = ChemistryEngine::new();
        chem_eng.settle_delay = Duration::from_millis(5);

        let act = Actuator::new();
        let err = chem_eng
            .dose_pump_with_recirc(
                &demo,
                &act,
                &room,
                "balance",
                15.0,
                0.0,
                true,
                false,
                Some(0.02),
            )
            .await
            .expect_err("Must abort when recirc pump draws < min watts");

        assert!(err.to_string().contains("Circulation interlock failed"));
        assert_eq!(
            demo.read_entity("number.f2_peri_balance_ml")
                .await
                .unwrap()
                .unwrap()
                .state,
            "300"
        );
    }

    #[tokio::test]
    async fn hard_caps_reject_oversized_ph_or_macro_dose() {
        let demo = DemoHaClient::new_seeded();
        let room = crate::seed_demo_room();
        let chem_eng = ChemistryEngine::new();
        let act = Actuator::new();

        // Single-dose pH cap (room cap is 35 mL)
        let err1 = chem_eng
            .dose_pump_with_recirc(
                &demo,
                &act,
                &room,
                "balance",
                40.0,
                0.0,
                true,
                false,
                Some(0.01),
            )
            .await
            .expect_err("Oversized pH dose must be rejected");
        assert!(err1.to_string().contains("Single-dose fuse"));

        // Daily pH budget cap (150 mL/day)
        let err2 = chem_eng
            .dose_pump_with_recirc(
                &demo,
                &act,
                &room,
                "balance",
                20.0,
                140.0,
                true,
                false,
                Some(0.01),
            )
            .await
            .expect_err("Daily pH budget must be rejected");
        assert!(err2.to_string().contains("Daily budget fuse"));

        // Single-dose macro cap (room cap is 500 mL)
        let err3 = chem_eng
            .dose_pump_with_recirc(
                &demo,
                &act,
                &room,
                "core",
                600.0,
                0.0,
                true,
                false,
                Some(0.01),
            )
            .await
            .expect_err("Oversized macro dose must be rejected");
        assert!(err3.to_string().contains("Single-dose fuse"));
    }
}
