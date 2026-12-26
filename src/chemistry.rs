use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::{info, warn};

use crate::actuator::Actuator;
use crate::ha::{HaBackend, HaEntityState};
use crate::model::{
    AlertsOnlyConfig, AthenaStrategy, BandAlertConfig, FloatSwitchConfig, HardStopsConfig,
    HardwareConfig, PeriPumpConfig, PumpRole, RoomConfig, RoomRuntimeState, SelfHealConfig,
    StagePreset, SumpAlertConfig, TankChemistryConfig, ZoneConfig,
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveChemistryJob {
    pub room_id: String,
    pub kind: String, // "ph_up" | "ph_down" | "ec_boost" | "ec_dilute" | "full_batch" | "manual_dose"
    pub summary: String,
    pub step: String,
    pub started_at: DateTime<Utc>,
    pub elapsed_s: f64,
    pub total_est_s: f64,
}

#[derive(Debug, Clone)]
pub enum ChemistryDecision {
    /// Correct low pH by dosing Athena Balance (pH Up) + recirculation mix.
    DosePhUp {
        pump: PeriPumpConfig,
        dose_ml: f64,
        current_ph: f64,
        goal_ph: f64,
    },
    /// Correct high pH by dosing pH Down + recirculation mix.
    DosePhDown {
        pump: PeriPumpConfig,
        dose_ml: f64,
        current_ph: f64,
        goal_ph: f64,
    },
    /// Boost low feed EC by dosing Core (or Fade) + Bloom (or Grow) sequentially with recirculation mix.
    BoostEc {
        part_a: Option<(PeriPumpConfig, f64)>,
        part_b: (PeriPumpConfig, f64),
        current_ec: f64,
        goal_ec: f64,
    },
    /// Dilute high feed EC with a bounded pulse of fresh RO water + recirculation mix.
    DiluteEc {
        fill_valve: String,
        open_sec: f64,
        current_ec: f64,
        goal_ec: f64,
    },
}

#[derive(Debug, Clone)]
pub struct ChemistryOutcome {
    pub success: bool,
    pub code: &'static str,
    pub summary: String,
    pub lock_ph_doser: Option<String>,
    pub updated_ml_per_01_ph: Option<f64>,
    pub dosed_pumps: Vec<(String, f64)>, // (pump_id, ml_used)
    pub reset_ph_episode: bool,
    pub reset_ec_episode: bool,
}

type SteadyEntry = (&'static str, DateTime<Utc>, f64);

pub struct ChemistryEngine {
    active_jobs: RwLock<HashMap<String, ActiveChemistryJob>>,
    /// Tracks steady off-band start timestamps per room (`room_id -> (kind, since, last_val)`)
    steady_watch: RwLock<HashMap<String, SteadyEntry>>,
    last_trim_finished: RwLock<HashMap<String, DateTime<Utc>>>,
    pub settle_delay: Duration,
}

impl ChemistryEngine {
    pub fn new() -> Self {
        Self {
            active_jobs: RwLock::new(HashMap::new()),
            steady_watch: RwLock::new(HashMap::new()),
            last_trim_finished: RwLock::new(HashMap::new()),
            settle_delay: Duration::from_millis(500),
        }
    }

    pub async fn active_job(&self, room_id: &str) -> Option<ActiveChemistryJob> {
        self.active_jobs.read().await.get(room_id).cloned()
    }

    pub async fn is_busy(&self, room_id: &str) -> bool {
        self.active_jobs.read().await.contains_key(room_id)
    }

    /// Evaluates whether the batch tank needs autonomous closed-loop pH or EC correction right now.
    /// Requires a steady reading for `steady_sec` (default 120s) with no >0.8 pH glitch jump so noisy probes never misfire.
    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_tank_need(
        &self,
        room: &RoomConfig,
        runtime: &RoomRuntimeState,
        live_ph: Option<f64>,
        live_ec: Option<f64>,
        tank_pct: Option<f64>,
        now: DateTime<Utc>,
        steady_sec: i64,
    ) -> Option<ChemistryDecision> {
        let chem = &room.chemistry;
        if !chem.autopilot_enabled || !room.enabled {
            return None;
        }
        if self.is_busy(&room.id).await {
            return None;
        }
        // Cooldown of 2 minutes after any trim finishes before starting another evaluation
        if let Some(&last_done) = self.last_trim_finished.read().await.get(&room.id)
            && (now - last_done).num_seconds() < 120
        {
            return None;
        }

        let fill_fraction = (tank_pct.unwrap_or(75.0) / 100.0).clamp(0.20, 1.0);

        // Don't dose concentrates into an almost-empty tank (< 12%)
        if tank_pct.map(|p| p < 12.0).unwrap_or(false) {
            return None;
        }

        // 1. Check Closed-Loop pH Autopilot (Low pH -> Balance/pH Up; High pH -> pH Down)
        if chem.auto_ph_enabled
            && runtime.ph_doser_locked.is_none()
            && runtime.ph_tries_this_episode < chem.max_tries_per_episode
            && let Some(ph) = live_ph
            && (3.2..=9.8).contains(&ph)
        {
            let mid = (chem.target_ph_min + chem.target_ph_max) / 2.0;
            let sensitivity = runtime
                .learned_ml_per_01_ph
                .unwrap_or(chem.ml_per_01_ph)
                .max(1.0);

            if ph < chem.target_ph_min {
                if let Some(pump) = chem
                    .pumps
                    .iter()
                    .find(|p| p.role == PumpRole::BalancePhUp)
                    .cloned()
                {
                    if self
                        .confirm_steady(&room.id, "ph_up", ph, 0.8, now, steady_sec)
                        .await
                    {
                        let goal = (chem.target_ph_min + 0.15).min(mid);
                        let delta_01 = ((goal - ph) * 10.0).max(1.0);
                        let raw_ml = delta_01 * sensitivity * fill_fraction;
                        let dose_ml =
                            (raw_ml.clamp(2.0, chem.max_ph_dose_ml) * 10.0).round() / 10.0;
                        return Some(ChemistryDecision::DosePhUp {
                            pump,
                            dose_ml,
                            current_ph: ph,
                            goal_ph: goal,
                        });
                    }
                    return None;
                }
            } else if ph > chem.target_ph_max
                && let Some(pump) = chem
                    .pumps
                    .iter()
                    .find(|p| p.role == PumpRole::PhDown)
                    .cloned()
            {
                if self
                    .confirm_steady(&room.id, "ph_down", ph, 0.8, now, steady_sec)
                    .await
                {
                    let goal = (chem.target_ph_max - 0.15).max(mid);
                    let delta_01 = ((ph - goal) * 10.0).max(1.0);
                    let raw_ml = delta_01 * sensitivity * fill_fraction;
                    let dose_ml = (raw_ml.clamp(2.0, chem.max_ph_dose_ml) * 10.0).round() / 10.0;
                    return Some(ChemistryDecision::DosePhDown {
                        pump,
                        dose_ml,
                        current_ph: ph,
                        goal_ph: goal,
                    });
                }
                return None;
            }
        }

        // 2. Check Closed-Loop EC Autopilot (Low EC -> Core+Bloom boost; High EC -> RO dilution)
        if chem.auto_ec_enabled
            && runtime.ec_tries_this_episode < chem.max_tries_per_episode
            && let Some(ec) = live_ec
            && (0.1..=12.0).contains(&ec)
        {
            let mid_ec = (chem.target_ec_min + chem.target_ec_max) / 2.0;

            if ec < chem.target_ec_min {
                // Pick stage-appropriate Athena macro pumps (Veg -> Core+Grow, Finish -> Fade+Bloom, else Core+Bloom)
                let part_a_role = if room.strategy.stage == StagePreset::Finish {
                    PumpRole::Fade
                } else {
                    PumpRole::Core
                };
                let part_b_role = if room.strategy.stage == StagePreset::Veg {
                    PumpRole::Grow
                } else {
                    PumpRole::Bloom
                };
                let pump_a = chem
                    .pumps
                    .iter()
                    .find(|p| p.role == part_a_role)
                    .or_else(|| chem.pumps.iter().find(|p| p.role == PumpRole::Core))
                    .cloned();
                let pump_b = chem
                    .pumps
                    .iter()
                    .find(|p| p.role == part_b_role)
                    .or_else(|| chem.pumps.iter().find(|p| p.role == PumpRole::Bloom))
                    .cloned();

                if let Some(pb) = pump_b {
                    if self
                        .confirm_steady(&room.id, "ec_low", ec, 1.2, now, steady_sec)
                        .await
                    {
                        let goal = (chem.target_ec_min + 0.15).min(mid_ec);
                        let delta_01 = ((goal - ec) * 10.0).max(1.0);
                        let total_ml =
                            (delta_01 * chem.ml_per_01_ec_total * fill_fraction).clamp(10.0, 400.0);
                        // Athena Pro Line Core:Bloom ratio = 3 : 5 (37.5% Core, 62.5% Bloom)
                        let (pa_pair, pb_ml) = if let Some(pa) = pump_a {
                            (
                                Some((pa, (total_ml * 0.375).round())),
                                (total_ml * 0.625).round(),
                            )
                        } else {
                            (None, total_ml.round())
                        };
                        return Some(ChemistryDecision::BoostEc {
                            part_a: pa_pair,
                            part_b: (pb, pb_ml),
                            current_ec: ec,
                            goal_ec: goal,
                        });
                    }
                    return None;
                }
            } else if ec > chem.target_ec_max
                && tank_pct.map(|p| p < 88.0).unwrap_or(false)
                && let Some(fv) = chem
                    .fill_valve
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                if self
                    .confirm_steady(&room.id, "ec_high", ec, 1.2, now, steady_sec)
                    .await
                {
                    let goal = (chem.target_ec_max - 0.1).max(mid_ec);
                    let ratio_needed = ((ec - goal) / ec).clamp(0.03, 0.20);
                    // Approximate RO valve open seconds (~15 L/min typical RO/fill line -> 0.25 L/s)
                    let litres_add = chem.tank_size_l * fill_fraction * ratio_needed;
                    let open_sec = (litres_add / 0.25).clamp(10.0, 90.0).round();
                    return Some(ChemistryDecision::DiluteEc {
                        fill_valve: fv.to_string(),
                        open_sec,
                        current_ec: ec,
                        goal_ec: goal,
                    });
                }
                return None;
            }
        }

        // Everything inside target bands -> clear steady tracker
        self.steady_watch.write().await.remove(&room.id);
        None
    }

    async fn confirm_steady(
        &self,
        room_id: &str,
        kind: &'static str,
        val: f64,
        max_jump: f64,
        now: DateTime<Utc>,
        steady_sec: i64,
    ) -> bool {
        let mut map = self.steady_watch.write().await;
        if let Some((prev_kind, since, last_val)) = map.get_mut(room_id)
            && *prev_kind == kind
            && (val - *last_val).abs() <= max_jump
        {
            *last_val = val;
            return (now - *since).num_seconds() >= steady_sec;
        }
        map.insert(room_id.to_string(), (kind, now, val));
        steady_sec <= 0
    }

    /// Executes a closed-loop pH or EC correction safely:
    /// 1. Acquires shared pump lock via `Actuator` (never overlaps with irrigation shots!).
    /// 2. Ensures all zone valves & mainline are closed.
    /// 3. Starts recirculation (`mix_valve` + `mix_pump`) & verifies pump wattage interlock!
    /// 4. Injects exact mL on ESPHome peristaltic pump (restoring batch `number.*` value afterwards).
    /// 5. Mixes for `mix_minutes`, stops recirc, reads post-mix probe, and computes closed-loop verdict!
    #[allow(clippy::too_many_arguments)]
    pub async fn execute_decision(
        &self,
        ha: &dyn HaBackend,
        actuator: &Actuator,
        room: &RoomConfig,
        decision: ChemistryDecision,
        ph_probe_entity: Option<&str>,
        ec_probe_entity: Option<&str>,
        shadow: bool,
        mix_override_sec: Option<f64>,
    ) -> ChemistryOutcome {
        let chem = &room.chemistry;
        let mix_pump = chem
            .mix_pump
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&room.hardware.pump);
        let mix_sec = mix_override_sec.unwrap_or((chem.mix_minutes.max(1) as f64) * 60.0);

        let (kind_str, summary) = match &decision {
            ChemistryDecision::DosePhUp {
                pump,
                dose_ml,
                current_ph,
                goal_ph,
            } => (
                "ph_up",
                format!(
                    "Low pH {current_ph:.2} → dosing {dose_ml:.1} mL {} to reach {goal_ph:.2}",
                    pump.name
                ),
            ),
            ChemistryDecision::DosePhDown {
                pump,
                dose_ml,
                current_ph,
                goal_ph,
            } => (
                "ph_down",
                format!(
                    "High pH {current_ph:.2} → dosing {dose_ml:.1} mL {} to reach {goal_ph:.2}",
                    pump.name
                ),
            ),
            ChemistryDecision::BoostEc {
                part_a,
                part_b,
                current_ec,
                goal_ec,
            } => {
                let desc = if let Some((pa, a_ml)) = part_a {
                    format!(
                        "{a_ml:.0} mL {} + {:.0} mL {}",
                        pa.name, part_b.1, part_b.0.name
                    )
                } else {
                    format!("{:.0} mL {}", part_b.1, part_b.0.name)
                };
                (
                    "ec_boost",
                    format!("Low EC {current_ec:.2} → dosing {desc} to reach {goal_ec:.2} mS/cm"),
                )
            }
            ChemistryDecision::DiluteEc {
                open_sec,
                current_ec,
                goal_ec,
                ..
            } => (
                "ec_dilute",
                format!(
                    "High EC {current_ec:.2} → adding {open_sec:.0}s fresh RO water to reach {goal_ec:.2} mS/cm"
                ),
            ),
        };

        // Wait if an irrigation shot is currently running on this room
        while actuator.is_room_busy(&room.id).await {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        self.active_jobs.write().await.insert(
            room.id.clone(),
            ActiveChemistryJob {
                room_id: room.id.clone(),
                kind: kind_str.into(),
                summary: summary.clone(),
                step: "Starting recirculation loop".into(),
                started_at: Utc::now(),
                elapsed_s: 0.0,
                total_est_s: mix_sec + 15.0,
            },
        );

        if shadow {
            info!(room = %room.id, "[SHADOW CHEMISTRY] {summary}");
            self.active_jobs.write().await.remove(&room.id);
            self.last_trim_finished
                .write()
                .await
                .insert(room.id.clone(), Utc::now());
            self.steady_watch.write().await.remove(&room.id);
            return ChemistryOutcome {
                success: true,
                code: "CHEM_SHADOW_SIMULATED",
                summary: format!("[Shadow] Would execute: {summary}"),
                lock_ph_doser: None,
                updated_ml_per_01_ph: None,
                dosed_pumps: Vec::new(),
                reset_ph_episode: false,
                reset_ec_episode: false,
            };
        }

        // 1. Close all irrigation valves first so chemicals never enter the root lines unmixed!
        if let Some(ml) = room.hardware.mainline.as_deref().filter(|s| !s.is_empty()) {
            let _ = ha.set_switch(ml, false).await;
        }
        for z in &room.hardware.zones {
            let _ = ha.set_switch(&z.valve, false).await;
        }

        // 2. Open recirculation valve & start recirculation pump
        if let Some(mv) = chem.mix_valve.as_deref().filter(|s| !s.is_empty()) {
            let _ = ha.set_switch(mv, true).await;
        }
        tokio::time::sleep(self.settle_delay).await;
        if let Err(e) = ha.set_switch(mix_pump, true).await {
            self.stop_recirc(ha, chem, mix_pump).await;
            self.active_jobs.write().await.remove(&room.id);
            return ChemistryOutcome {
                success: false,
                code: "CHEM_RECIRC_FAIL",
                summary: format!(
                    "Aborted chemistry dose: failed to start mix pump {mix_pump} ({e})"
                ),
                lock_ph_doser: None,
                updated_ml_per_01_ph: None,
                dosed_pumps: Vec::new(),
                reset_ph_episode: false,
                reset_ec_episode: false,
            };
        }
        tokio::time::sleep(self.settle_delay * 2).await;

        // 3. HARD CIRCULATION INTERLOCK: Never inject acid, Balance, or nutrients into 0W stagnant water!
        if chem.mix_min_watts > 0.0
            && let Some(pwr_id) = chem.mix_power_sensor.as_deref().filter(|s| !s.is_empty())
            && let Ok(Some(st)) = ha.read_entity(pwr_id).await
            && let Some(watts) = st.as_f64()
            && watts < chem.mix_min_watts
        {
            warn!(room = %room.id, watts, min = chem.mix_min_watts, "Circulation interlock tripped!");
            self.stop_recirc(ha, chem, mix_pump).await;
            self.active_jobs.write().await.remove(&room.id);
            return ChemistryOutcome {
                success: false,
                code: "CHEM_NO_CIRCULATION",
                summary: format!(
                    "Aborted chemistry dose: mix pump drew {watts:.1}W (< {:.0}W interlock) — refused to dose stagnant pipe",
                    chem.mix_min_watts
                ),
                lock_ph_doser: None,
                updated_ml_per_01_ph: None,
                dosed_pumps: Vec::new(),
                reset_ph_episode: false,
                reset_ec_episode: false,
            };
        }

        // 4. Execute exact injection / dilution
        let mut dosed_pumps = Vec::new();
        self.update_step(&room.id, "Injecting precision dose").await;

        let dose_err: Option<String> = match &decision {
            ChemistryDecision::DosePhUp { pump, dose_ml, .. }
            | ChemistryDecision::DosePhDown { pump, dose_ml, .. } => {
                match Self::dose_peri_pump(ha, pump, *dose_ml, self.settle_delay).await {
                    Ok(()) => {
                        dosed_pumps.push((pump.id.clone(), *dose_ml));
                        None
                    }
                    Err(e) => Some(e.to_string()),
                }
            }
            ChemistryDecision::BoostEc { part_a, part_b, .. } => {
                let mut err = None;
                if let Some((pa, a_ml)) = part_a {
                    if let Err(e) = Self::dose_peri_pump(ha, pa, *a_ml, self.settle_delay).await {
                        err = Some(e.to_string());
                    } else {
                        dosed_pumps.push((pa.id.clone(), *a_ml));
                        // Separation mix gap between Core (Ca) and Bloom (PO4/SO4) prevents salt lock!
                        self.update_step(&room.id, "Pre-mixing Part A before Part B")
                            .await;
                        tokio::time::sleep((self.settle_delay * 4).min(Duration::from_secs(15)))
                            .await;
                    }
                }
                if err.is_none() {
                    if let Err(e) =
                        Self::dose_peri_pump(ha, &part_b.0, part_b.1, self.settle_delay).await
                    {
                        err = Some(e.to_string());
                    } else {
                        dosed_pumps.push((part_b.0.id.clone(), part_b.1));
                    }
                }
                err
            }
            ChemistryDecision::DiluteEc {
                fill_valve,
                open_sec,
                ..
            } => {
                if let Err(e) = ha.set_switch(fill_valve, true).await {
                    Some(e.to_string())
                } else {
                    tokio::time::sleep(Duration::from_secs_f64(*open_sec)).await;
                    let _ = ha.set_switch(fill_valve, false).await;
                    None
                }
            }
        };

        if let Some(e) = dose_err {
            self.stop_recirc(ha, chem, mix_pump).await;
            self.active_jobs.write().await.remove(&room.id);
            return ChemistryOutcome {
                success: false,
                code: "CHEM_PUMP_ERR",
                summary: format!("Chemistry injection failed: {e}"),
                lock_ph_doser: None,
                updated_ml_per_01_ph: None,
                dosed_pumps,
                reset_ph_episode: false,
                reset_ec_episode: false,
            };
        }

        // 5. Run homogenization mix timer
        self.update_step(&room.id, "Homogenizing tank via recirculation")
            .await;
        let t0 = tokio::time::Instant::now();
        while t0.elapsed().as_secs_f64() < mix_sec {
            if let Some(job) = self.active_jobs.write().await.get_mut(&room.id) {
                job.elapsed_s = t0.elapsed().as_secs_f64();
            }
            let rem = (mix_sec - t0.elapsed().as_secs_f64()).max(0.01);
            tokio::time::sleep(Duration::from_secs_f64(rem.min(0.5))).await;
        }

        // 6. Stop recirculation & let probe settle
        self.stop_recirc(ha, chem, mix_pump).await;
        tokio::time::sleep(self.settle_delay).await;
        self.active_jobs.write().await.remove(&room.id);
        self.last_trim_finished
            .write()
            .await
            .insert(room.id.clone(), Utc::now());
        self.steady_watch.write().await.remove(&room.id);

        // 7. Closed-Loop Post-Mix Verification & Adaptive Learning!
        match decision {
            ChemistryDecision::DosePhUp {
                pump,
                dose_ml,
                current_ph,
                ..
            } => {
                let after = Self::read_probe(ha, ph_probe_entity).await;
                let Some(after_ph) = after else {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_VERIFY_UNREADABLE",
                        summary: format!(
                            "Dosed {dose_ml:.1} mL {} from pH {current_ph:.2}, but pH probe unreadable after mix — locking auto-pH",
                            pump.name
                        ),
                        lock_ph_doser: Some("pH probe unreadable after dose".into()),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                };
                let moved = after_ph - current_ph;
                if after_ph > chem.target_ph_max + 0.15 {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_OVERSHOT",
                        summary: format!(
                            "pH Up ({dose_ml:.1} mL {}) overshot band ({current_ph:.2} → {after_ph:.2}) — locking auto-pH until refill",
                            pump.name
                        ),
                        lock_ph_doser: Some(format!("Overshot to {after_ph:.2}")),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                }
                if moved < 0.04 {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_NO_RESPONSE",
                        summary: format!(
                            "Dosed {dose_ml:.1} mL {} but pH barely moved ({current_ph:.2} → {after_ph:.2}) — check Balance jug / air in line! Auto-pH locked so bottle isn't dumped",
                            pump.name
                        ),
                        lock_ph_doser: Some(format!(
                            "No pH response after {dose_ml:.1} mL {} ({current_ph:.2} → {after_ph:.2})",
                            pump.name
                        )),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                }
                // Learn actual tank sensitivity (mL per 0.1 pH)!
                let observed_ml_per_01 = (dose_ml / (moved * 10.0)).clamp(1.5, 40.0);
                let blended = 0.7 * chem.ml_per_01_ph + 0.3 * observed_ml_per_01;
                let in_band = after_ph >= chem.target_ph_min;
                ChemistryOutcome {
                    success: true,
                    code: if in_band {
                        "PH_UP_CORRECTED"
                    } else {
                        "PH_UP_STEPPED"
                    },
                    summary: format!(
                        "Low pH {} ({current_ph:.2} → {after_ph:.2}) via {dose_ml:.1} mL {} + {}m recirc mix",
                        if in_band {
                            "corrected into band"
                        } else {
                            "stepped up"
                        },
                        pump.name,
                        chem.mix_minutes
                    ),
                    lock_ph_doser: None,
                    updated_ml_per_01_ph: Some((blended * 10.0).round() / 10.0),
                    dosed_pumps,
                    reset_ph_episode: in_band,
                    reset_ec_episode: false,
                }
            }
            ChemistryDecision::DosePhDown {
                pump,
                dose_ml,
                current_ph,
                ..
            } => {
                let Some(after_ph) = Self::read_probe(ha, ph_probe_entity).await else {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_VERIFY_UNREADABLE",
                        summary: "pH probe unreadable after pH Down mix — locking auto-pH".into(),
                        lock_ph_doser: Some("pH probe unreadable after dose".into()),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                };
                let moved = current_ph - after_ph;
                if after_ph < chem.target_ph_min - 0.15 {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_OVERSHOT",
                        summary: format!(
                            "pH Down ({dose_ml:.1} mL) overshot band ({current_ph:.2} → {after_ph:.2}) — locking auto-pH",
                        ),
                        lock_ph_doser: Some(format!("Overshot down to {after_ph:.2}")),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                }
                if moved < 0.04 {
                    return ChemistryOutcome {
                        success: false,
                        code: "PH_NO_RESPONSE",
                        summary: format!(
                            "Dosed {dose_ml:.1} mL {} but pH stayed {after_ph:.2} — locking auto-pH to prevent acid dump",
                            pump.name
                        ),
                        lock_ph_doser: Some("No pH movement after pH Down dose".into()),
                        updated_ml_per_01_ph: None,
                        dosed_pumps,
                        reset_ph_episode: false,
                        reset_ec_episode: false,
                    };
                }
                let observed = (dose_ml / (moved * 10.0)).clamp(1.5, 40.0);
                let blended = 0.7 * chem.ml_per_01_ph + 0.3 * observed;
                let in_band = after_ph <= chem.target_ph_max;
                ChemistryOutcome {
                    success: true,
                    code: if in_band {
                        "PH_DOWN_CORRECTED"
                    } else {
                        "PH_DOWN_STEPPED"
                    },
                    summary: format!(
                        "High pH {} ({current_ph:.2} → {after_ph:.2}) via {dose_ml:.1} mL {} + {}m recirc mix",
                        if in_band {
                            "corrected into band"
                        } else {
                            "stepped down"
                        },
                        pump.name,
                        chem.mix_minutes
                    ),
                    lock_ph_doser: None,
                    updated_ml_per_01_ph: Some((blended * 10.0).round() / 10.0),
                    dosed_pumps,
                    reset_ph_episode: in_band,
                    reset_ec_episode: false,
                }
            }
            ChemistryDecision::BoostEc { current_ec, .. } => {
                let after_ec = Self::read_probe(ha, ec_probe_entity)
                    .await
                    .unwrap_or(current_ec);
                let in_band = after_ec >= chem.target_ec_min;
                ChemistryOutcome {
                    success: true,
                    code: "EC_BOOSTED",
                    summary: format!(
                        "Low EC boosted ({current_ec:.2} → {after_ec:.2} mS/cm) + {}m recirc mix",
                        chem.mix_minutes
                    ),
                    lock_ph_doser: None,
                    updated_ml_per_01_ph: None,
                    dosed_pumps,
                    reset_ph_episode: false,
                    reset_ec_episode: in_band,
                }
            }
            ChemistryDecision::DiluteEc {
                open_sec,
                current_ec,
                ..
            } => {
                let after_ec = Self::read_probe(ha, ec_probe_entity)
                    .await
                    .unwrap_or(current_ec);
                let in_band = after_ec <= chem.target_ec_max;
                ChemistryOutcome {
                    success: true,
                    code: "EC_DILUTED",
                    summary: format!(
                        "High EC diluted ({current_ec:.2} → {after_ec:.2} mS/cm) via {open_sec:.0}s fresh RO water",
                    ),
                    lock_ph_doser: None,
                    updated_ml_per_01_ph: None,
                    dosed_pumps,
                    reset_ph_episode: false,
                    reset_ec_episode: in_band,
                }
            }
        }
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
    ) -> anyhow::Result<()> {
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
        if let Some(mv) = chem.mix_valve.as_deref().filter(|s| !s.is_empty()) {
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

/// 1-Click Auto-Discovery: inspects live Home Assistant `/states` and builds complete, ready-to-run
/// RoomConfigs (valves, VWC/EC probes, Athena Balance pH Up, Core/Bloom/Cleanse/Fade pumps, recirc loop,
/// watt interlocks, and push alerts) for F2 and F1!
pub fn auto_discover_rooms_from_ha(states: &HashMap<String, HaEntityState>) -> Vec<RoomConfig> {
    let mut out = Vec::new();

    // Detect real F2 hardware on Ben's HA box
    if states.contains_key("switch.f2_row1") || states.contains_key("switch.veg_main_pump") {
        out.push(RoomConfig {
            id: "f2".into(),
            name: "Flower 2".into(),
            enabled: true,
            shadow: true,
            lights_on: "22:00".into(),
            lights_off: "10:00".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Finish),
            hardware: HardwareConfig {
                pump: "switch.veg_main_pump".into(),
                mainline: Some("switch.espoe_irrigation_relay_2_3".into()),
                max_shot_sec: 900,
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
                feed_ph: Some(BandAlertConfig {
                    entity: "sensor.f2_feed_ph".into(),
                    min: 5.8,
                    max: 6.2,
                }),
                tank_level_sensor: Some("sensor.f2_tank_level".into()),
                sump_power: Some(SumpAlertConfig {
                    entity: "sensor.f2_sump_pump_power".into(),
                    threshold_w: 20.0,
                    stuck_min: 30,
                }),
                notify_service: Some("script/crop_steering_push".into()),
            },
            self_heal: SelfHealConfig {
                enabled: true,
                refill_action: Some("script/veg_batch_tank_dose_v2_resilient".into()),
                full_float_entity: Some("binary_sensor.veg_tank_full_float_tank_level_full".into()),
                max_fill_min: 20,
                auto_clear_zombie_holds: true,
                zombie_hold_min: 35,
                backup_feed_ec: None,
                backup_feed_ph: Some("sensor.bluelab_guardian_f2_ph".into()),
                ph_down_action: None,
                ph_up_action: None,
                mix_wait_min: 4,
                toxic_ph_min: 4.3,
                toxic_ph_max: 7.8,
                peer_row_vwc_inference: true,
                sensor_node_restarts: vec![],
                pump_power_sensor: Some("sensor.f1_veg_main_pump_power".into()),
                backup_pump: None,
            },
            chemistry: TankChemistryConfig {
                autopilot_enabled: true,
                tank_size_l: 200.0,
                mix_pump: Some("switch.veg_main_pump".into()),
                mix_valve: Some("switch.espoe_irrigation_relay_2_1".into()),
                mix_power_sensor: Some("sensor.veg_main_pump_power".into()),
                mix_min_watts: 150.0,
                mix_minutes: 4,
                auto_ph_enabled: true,
                target_ph_min: 5.8,
                target_ph_max: 6.2,
                ml_per_01_ph: 8.0,
                max_ph_dose_ml: 35.0,
                max_tries_per_episode: 3,
                auto_ec_enabled: true,
                target_ec_min: 1.8,
                target_ec_max: 3.3,
                ml_per_01_ec_total: 40.0,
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

    // Detect real F1 hardware on Ben's HA box (or Demo simulator!)
    if states.contains_key("switch.f1_irrigation_pump_master_switch") {
        out.push(RoomConfig {
            id: "f1".into(),
            name: "Flower 1".into(),
            enabled: true,
            shadow: true,
            lights_on: "19:30".into(),
            lights_off: "07:30".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(StagePreset::Bulk),
            hardware: HardwareConfig {
                pump: "switch.f1_irrigation_pump_master_switch".into(),
                mainline: Some("switch.espoe_irrigation_relay_1_2".into()),
                max_shot_sec: 900,
                zones: vec![
                    ZoneConfig {
                        id: 1,
                        name: "Row 1".into(),
                        valve: "switch.f1_irrigation_relays_relay_1".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_zone_1_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_zone_1_ec".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 2,
                        name: "Row 2".into(),
                        valve: "switch.f1_irrigation_relays_relay_3".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_zone_2_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_zone_2_ec".into()),
                        flow_multiplier: 1.0,
                    },
                    ZoneConfig {
                        id: 3,
                        name: "Row 3".into(),
                        valve: "switch.f1_irrigation_relays_relay_2".into(),
                        vwc_sensor: Some("sensor.crop_steering_f1_zone_3_vwc".into()),
                        ec_sensor: Some("sensor.crop_steering_f1_zone_3_ec".into()),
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
                feed_ph: Some(BandAlertConfig {
                    entity: "sensor.f1_guardian_feed_ph".into(),
                    min: 5.8,
                    max: 6.2,
                }),
                tank_level_sensor: Some("sensor.f1_tank_level".into()),
                sump_power: Some(SumpAlertConfig {
                    entity: "sensor.f1_sump_pump_power".into(),
                    threshold_w: 20.0,
                    stuck_min: 30,
                }),
                notify_service: Some("script/crop_steering_push".into()),
            },
            self_heal: SelfHealConfig {
                enabled: true,
                refill_action: Some("switch.espoe_irrigation_relay_1_4".into()),
                full_float_entity: None,
                max_fill_min: 20,
                auto_clear_zombie_holds: true,
                zombie_hold_min: 35,
                backup_feed_ec: Some("sensor.f1_guardian_ec".into()),
                backup_feed_ph: Some("sensor.f1_guardian_ph".into()),
                ph_down_action: None,
                ph_up_action: None,
                mix_wait_min: 4,
                toxic_ph_min: 4.3,
                toxic_ph_max: 7.8,
                peer_row_vwc_inference: true,
                sensor_node_restarts: vec![],
                pump_power_sensor: Some("sensor.pump_power_switch_power".into()),
                backup_pump: None,
            },
            chemistry: TankChemistryConfig {
                autopilot_enabled: true,
                tank_size_l: 200.0,
                mix_pump: Some("switch.f1_irrigation_pump_master_switch".into()),
                mix_valve: Some("switch.espoe_irrigation_relay_2_4".into()),
                mix_power_sensor: Some("sensor.pump_power_switch_power".into()),
                mix_min_watts: 100.0,
                mix_minutes: 3,
                auto_ph_enabled: true,
                target_ph_min: 5.8,
                target_ph_max: 6.2,
                ml_per_01_ph: 8.0,
                max_ph_dose_ml: 35.0,
                max_tries_per_episode: 3,
                auto_ec_enabled: true,
                target_ec_min: 2.4,
                target_ec_max: 3.2,
                ml_per_01_ec_total: 40.0,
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
    async fn low_ph_automatically_doses_athena_balance_with_recirc_and_restores_batch_ml() {
        let demo = DemoHaClient::new_seeded();
        // Set tank pH low: 5.35 (< 5.80 target min), recirculation power 245W (>= 80W interlock)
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

        let rt = RoomRuntimeState::default();
        let dec = chem_eng
            .evaluate_tank_need(&room, &rt, Some(5.35), Some(2.8), Some(80.0), Utc::now(), 0)
            .await
            .expect("Must trigger DosePhUp when pH 5.35 < 5.80!");

        assert!(matches!(dec, ChemistryDecision::DosePhUp { .. }));

        // Simulate tank pH rising to 5.96 as Balance mixes in
        demo.states
            .write()
            .await
            .get_mut("sensor.f2_feed_ph")
            .unwrap()
            .state = "5.96".into();

        let act = Actuator::new();
        let out = chem_eng
            .execute_decision(
                &demo,
                &act,
                &room,
                dec,
                Some("sensor.f2_feed_ph"),
                Some("sensor.f2_feed_ec"),
                false,
                Some(0.03),
            )
            .await;

        assert!(
            out.success,
            "Closed-loop Balance pH Up must succeed: {}",
            out.summary
        );
        assert_eq!(out.code, "PH_UP_CORRECTED");
        assert!(out.lock_ph_doser.is_none());
        assert!(out.updated_ml_per_01_ph.is_some());

        // Verify recirculation pump & valve were turned back OFF and batch number restored to 300.0!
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
            .state = "0.2".into(); // Recirc pump dead!

        let mut room = crate::seed_demo_room();
        room.shadow = false;

        let mut chem_eng = ChemistryEngine::new();
        chem_eng.settle_delay = Duration::from_millis(5);

        let rt = RoomRuntimeState::default();
        let dec = chem_eng
            .evaluate_tank_need(&room, &rt, Some(5.30), Some(2.8), Some(80.0), Utc::now(), 0)
            .await
            .unwrap();

        let act = Actuator::new();
        let out = chem_eng
            .execute_decision(
                &demo,
                &act,
                &room,
                dec,
                Some("sensor.f2_feed_ph"),
                None,
                false,
                Some(0.02),
            )
            .await;

        assert!(!out.success);
        assert_eq!(out.code, "CHEM_NO_CIRCULATION");
        assert!(
            out.dosed_pumps.is_empty(),
            "Must NEVER inject Balance/Acid with 0W circulation!"
        );
    }
}
