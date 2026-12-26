use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use chrono::Utc;
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, RwLock, broadcast};
use tower_http::cors::CorsLayer;
use tracing::{info, warn};

use crate::actuator::{ActiveShotInfo, Actuator};
use crate::chemistry::{
    ActiveChemistryJob, ChemistryDecision, ChemistryEngine, auto_discover_rooms_from_ha,
};
use crate::engine::{self, SensorReading, ZoneEvaluation};
use crate::ha::{EntityPickerItem, HaBackend, HaEntityState};
use crate::healer::{HealAction, HealCommand, SelfHealer, resolve_probe, resolve_zone_vwc_healed};
use crate::model::{
    AthenaStrategy, CurvePreview, Phase, RoomConfig, RoomRuntimeState, StagePreset,
    ZoneRuntimeState, simulate_24h,
};
use crate::safety::{ActiveAlert, HardStop, SafetyMonitor};
use crate::store::{EventRecord, SamplePoint, ShotRecord, Store};

#[derive(Embed)]
#[folder = "web/dist"]
struct WebAssets;

pub struct ManagedRoom {
    pub config: RoomConfig,
    pub runtime: RoomRuntimeState,
    pub last_evals: BTreeMap<u32, ZoneEvaluation>,
    pub last_hard_stop: Option<HardStop>,
    pub last_alerts: Vec<ActiveAlert>,
    pub last_remedy: Option<String>,
}

pub struct AppState {
    pub global_shadow: bool,
    pub store: Arc<Store>,
    pub ha: Arc<dyn HaBackend>,
    pub actuator: Arc<Actuator>,
    pub chemistry: Arc<ChemistryEngine>,
    pub safety: Mutex<SafetyMonitor>,
    pub healer: Mutex<SelfHealer>,
    pub rooms: RwLock<BTreeMap<String, ManagedRoom>>,
    pub ha_states: RwLock<HashMap<String, HaEntityState>>,
    pub tx: broadcast::Sender<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ZoneLiveView {
    pub id: u32,
    pub name: String,
    pub valve: String,
    pub vwc_sensor: Option<String>,
    pub ec_sensor: Option<String>,
    pub vwc: Option<f64>,
    pub ec: Option<f64>,
    pub sensor_status: SensorReading,
    pub peer_healed_note: Option<String>,
    pub isolated_fault: Option<String>,
    pub eval: Option<ZoneEvaluation>,
    pub runtime: ZoneRuntimeState,
    pub p1_shot_ml: f64,
    pub p1_shot_sec: f64,
    pub p2_shot_ml: f64,
    pub p2_shot_sec: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RoomLiveView {
    pub config: RoomConfig,
    pub effective_shadow: bool,
    pub hard_stop: Option<HardStop>,
    pub active_remedy: Option<String>,
    pub active_chemistry: Option<ActiveChemistryJob>,
    pub ph_doser_locked: Option<String>,
    pub learned_ml_per_01_ph: Option<f64>,
    pub alerts: Vec<ActiveAlert>,
    pub active_shot: Option<ActiveShotInfo>,
    pub feed_ec: Option<f64>,
    pub feed_ec_failover: bool,
    pub feed_ph: Option<f64>,
    pub feed_ph_failover: bool,
    pub tank_level_pct: Option<f64>,
    pub zones: Vec<ZoneLiveView>,
    pub preview: CurvePreview,
    pub recent_shots: Vec<ShotRecord>,
    pub recent_events: Vec<EventRecord>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemSnapshot {
    pub version: &'static str,
    pub global_shadow: bool,
    pub ha_mode: &'static str,
    pub ha_connected: bool,
    pub now_utc: String,
    pub rooms: Vec<RoomLiveView>,
}

impl AppState {
    pub async fn build_snapshot(&self) -> SystemSnapshot {
        let ha_states = self.ha_states.read().await;
        let active_shots = self.actuator.active_shots_snapshot().await;
        let rooms_guard = self.rooms.read().await;

        let mut rooms_out = Vec::with_capacity(rooms_guard.len());
        for (id, mr) in rooms_guard.iter() {
            let cfg = &mr.config;
            let active_shot = active_shots.iter().find(|s| &s.room_id == id).cloned();
            let resolved_ec = resolve_probe(
                cfg.alerts.feed_ec.as_ref().map(|b| b.entity.as_str()),
                cfg.self_heal.backup_feed_ec.as_deref(),
                0.05,
                15.0,
                &ha_states,
            );
            let resolved_ph = resolve_probe(
                cfg.alerts.feed_ph.as_ref().map(|b| b.entity.as_str()),
                cfg.self_heal.backup_feed_ph.as_deref(),
                3.0,
                10.5,
                &ha_states,
            );
            let tank_level_pct = cfg
                .alerts
                .tank_level_sensor
                .as_ref()
                .and_then(|eid| ha_states.get(eid))
                .and_then(|s| s.as_f64());

            let mut zones = Vec::with_capacity(cfg.hardware.zones.len());
            for z in &cfg.hardware.zones {
                let (reading, peer_note) = resolve_zone_vwc_healed(cfg, z.id, &ha_states);
                let ec = z
                    .ec_sensor
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .and_then(|eid| ha_states.get(eid))
                    .and_then(|s| s.as_f64());
                zones.push(ZoneLiveView {
                    id: z.id,
                    name: z.name.clone(),
                    valve: z.valve.clone(),
                    vwc_sensor: z.vwc_sensor.clone(),
                    ec_sensor: z.ec_sensor.clone(),
                    vwc: reading.live_vwc(),
                    ec,
                    sensor_status: reading,
                    peer_healed_note: peer_note,
                    isolated_fault: mr.runtime.isolated_zones.get(&z.id).cloned(),
                    eval: mr.last_evals.get(&z.id).cloned(),
                    runtime: mr.runtime.zones.get(&z.id).cloned().unwrap_or_default(),
                    p1_shot_ml: cfg.shot_ml(cfg.strategy.p1_shot_pct),
                    p1_shot_sec: cfg.shot_seconds(cfg.strategy.p1_shot_pct, z.flow_multiplier),
                    p2_shot_ml: cfg.shot_ml(cfg.strategy.p2_shot_pct),
                    p2_shot_sec: cfg.shot_seconds(cfg.strategy.p2_shot_pct, z.flow_multiplier),
                });
            }

            let active_chemistry = self.chemistry.active_job(id).await;
            rooms_out.push(RoomLiveView {
                config: cfg.clone(),
                effective_shadow: self.global_shadow || cfg.shadow,
                hard_stop: mr.last_hard_stop.clone(),
                active_remedy: mr.last_remedy.clone(),
                active_chemistry,
                ph_doser_locked: mr.runtime.ph_doser_locked.clone(),
                learned_ml_per_01_ph: mr.runtime.learned_ml_per_01_ph,
                alerts: mr.last_alerts.clone(),
                active_shot,
                feed_ec: resolved_ec.map(|(v, _)| v),
                feed_ec_failover: resolved_ec.map(|(_, b)| b).unwrap_or(false),
                feed_ph: resolved_ph.map(|(v, _)| v),
                feed_ph_failover: resolved_ph.map(|(_, b)| b).unwrap_or(false),
                tank_level_pct,
                zones,
                preview: simulate_24h(cfg),
                recent_shots: self.store.recent_shots(id, 25).unwrap_or_default(),
                recent_events: self.store.recent_events(id, 20).unwrap_or_default(),
            });
        }

        SystemSnapshot {
            version: env!("CARGO_PKG_VERSION"),
            global_shadow: self.global_shadow,
            ha_mode: self.ha.mode_label(),
            ha_connected: !ha_states.is_empty(),
            now_utc: Utc::now().to_rfc3339(),
            rooms: rooms_out,
        }
    }

    pub async fn broadcast_state(&self) {
        if self.tx.receiver_count() == 0 {
            return;
        }
        let snap = self.build_snapshot().await;
        if let Ok(s) = serde_json::to_string(&snap) {
            let _ = self.tx.send(s);
        }
    }

    /// Runs one deterministic pass across all rooms: refreshes HA states, evaluates the 3 Hard Stops,
    /// emits non-blocking alerts, evaluates Athena P1/P2/P3 per zone, and spawns due shots.
    pub async fn tick_once(self: &Arc<Self>, record_samples: bool) {
        match self.ha.fetch_all_states().await {
            Ok(fresh) => {
                *self.ha_states.write().await = fresh;
            }
            Err(e) => {
                warn!("Failed to poll Home Assistant states: {e}");
            }
        }

        let now = Utc::now();
        let ha_states = self.ha_states.read().await.clone();
        type PendingChem = (
            RoomConfig,
            ChemistryDecision,
            Option<String>,
            Option<String>,
            bool,
        );
        let mut to_spawn = Vec::new();
        let mut chem_to_spawn: Vec<PendingChem> = Vec::new();
        let mut outbound_pushes: Vec<(String, String, String)> = Vec::new();
        let mut heal_commands: Vec<(String, bool, HealAction)> = Vec::new();

        {
            let mut rooms = self.rooms.write().await;
            let mut safety = self.safety.lock().await;
            let mut healer = self.healer.lock().await;

            for (room_id, mr) in rooms.iter_mut() {
                let effective_shadow = self.global_shadow || mr.config.shadow;
                let prev_fault = mr.runtime.latched_fault.clone();

                // 1. Run Autonomous Self-Healer BEFORE deciding whether a blocker stops watering!
                let heal_status =
                    healer.evaluate_and_heal(&mr.config, &mut mr.runtime, &ha_states, now);
                for act in &heal_status.actions {
                    let _ = self
                        .store
                        .record_event(room_id, "heal", act.code, &act.description);
                    if !effective_shadow && let Some(svc) = &mr.config.alerts.notify_service {
                        outbound_pushes.push((
                            svc.clone(),
                            format!("Xylem Self-Heal: {}", mr.config.name),
                            act.description.clone(),
                        ));
                    }
                    heal_commands.push((room_id.clone(), effective_shadow, act.clone()));
                }

                let mut hard_stop =
                    safety.check_hard_stop(&mr.config, &mut mr.runtime, &ha_states, now);
                if hard_stop.is_none()
                    && let Some(tox_or_timeout) = &heal_status.hard_block
                {
                    hard_stop = Some(HardStop::HardwareFault {
                        reason: tox_or_timeout.clone(),
                        latched: mr.runtime.latched_fault.is_some(),
                    });
                }

                // If a hard stop just latched or activated while a shot is running, cancel immediately
                if hard_stop.is_some() && self.actuator.is_room_busy(room_id).await {
                    self.actuator.cancel_room(room_id).await;
                }
                if mr.runtime.latched_fault != prev_fault {
                    let _ = self.store.save_runtime(room_id, &mr.runtime);
                    if let Some(fault) = &mr.runtime.latched_fault {
                        let _ =
                            self.store
                                .record_event(room_id, "critical", "HARDWARE_FAULT", fault);
                        if !effective_shadow && let Some(svc) = &mr.config.alerts.notify_service {
                            outbound_pushes.push((
                                svc.clone(),
                                format!("Xylem STOP: {}", mr.config.name),
                                fault.clone(),
                            ));
                        }
                    }
                }

                // Non-blocking alerts (never block watering!)
                let alerts = safety.evaluate_alerts(&mr.config, &ha_states, now);
                for al in &alerts {
                    if safety.should_push_notify(&al.key, now) {
                        let _ = self
                            .store
                            .record_event(room_id, "warning", al.code, &al.message);
                        if !effective_shadow && let Some(svc) = &mr.config.alerts.notify_service {
                            outbound_pushes.push((
                                svc.clone(),
                                format!("Xylem Alert: {}", mr.config.name),
                                al.message.clone(),
                            ));
                        }
                    }
                }

                let clock = engine::now_photoperiod(&mr.config);
                let room_busy = self.actuator.is_room_busy(room_id).await;
                let mut chem_busy = self.chemistry.is_busy(room_id).await;

                // Evaluate Closed-Loop Tank Chemistry Autopilot (Low pH -> Balance, High pH -> pH Down, Low/High EC)
                let tank_pct = mr
                    .config
                    .alerts
                    .tank_level_sensor
                    .as_deref()
                    .and_then(|eid| ha_states.get(eid))
                    .and_then(|s| s.as_f64());
                if hard_stop.is_none()
                    && heal_status.hold_shots_briefly.is_none()
                    && !room_busy
                    && !chem_busy
                    && let Some(dec) = self
                        .chemistry
                        .evaluate_tank_need(
                            &mr.config,
                            &mr.runtime,
                            heal_status.resolved_feed_ph.map(|(v, _)| v),
                            heal_status.resolved_feed_ec.map(|(v, _)| v),
                            tank_pct,
                            now,
                            45, // steady for 45s before firing automatic closed-loop trim
                        )
                        .await
                {
                    chem_busy = true;
                    let ph_ent = if heal_status
                        .resolved_feed_ph
                        .map(|(_, b)| b)
                        .unwrap_or(false)
                    {
                        mr.config.self_heal.backup_feed_ph.clone()
                    } else {
                        mr.config.alerts.feed_ec.as_ref(); // keep borrow clean
                        mr.config.alerts.feed_ph.as_ref().map(|b| b.entity.clone())
                    };
                    let ec_ent = if heal_status
                        .resolved_feed_ec
                        .map(|(_, b)| b)
                        .unwrap_or(false)
                    {
                        mr.config.self_heal.backup_feed_ec.clone()
                    } else {
                        mr.config.alerts.feed_ec.as_ref().map(|b| b.entity.clone())
                    };
                    chem_to_spawn.push((mr.config.clone(), dec, ph_ent, ec_ent, effective_shadow));
                }

                let mut queued_for_room = false;

                for z in &mr.config.hardware.zones {
                    let (reading, peer_note) =
                        resolve_zone_vwc_healed(&mr.config, z.id, &ha_states);
                    if record_samples {
                        let ec = z
                            .ec_sensor
                            .as_deref()
                            .and_then(|eid| ha_states.get(eid))
                            .and_then(|s| s.as_f64());
                        let _ = self.store.record_sample(
                            room_id,
                            z.id,
                            now.timestamp(),
                            reading.live_vwc(),
                            ec,
                        );
                    }

                    let z_state = mr.runtime.zones.entry(z.id).or_default();
                    let prev_day = z_state.grow_day_key;
                    let mut ev =
                        engine::evaluate_zone(now, clock, &mr.config, z, &reading, z_state);
                    if let Some(note) = peer_note {
                        ev.status_line = format!("{} · {note}", ev.status_line);
                    }
                    if z_state.grow_day_key != prev_day {
                        let _ = self.store.save_runtime(room_id, &mr.runtime);
                    }

                    if let Some(stop) = &hard_stop {
                        ev.status_line = stop.summary();
                        ev.fire = None;
                    } else if chem_busy {
                        ev.status_line =
                            "Waiting briefly: Tank Chemistry Autopilot dosing & recirculating"
                                .into();
                        ev.fire = None;
                    } else if let Some(remedy_wait) = &heal_status.hold_shots_briefly {
                        ev.status_line = remedy_wait.clone();
                        ev.fire = None;
                    } else if let Some(iso_reason) = mr.runtime.isolated_zones.get(&z.id) {
                        ev.status_line = format!("Isolated: {iso_reason}");
                        ev.fire = None;
                    } else if let Some(req) = ev.fire.clone()
                        && !room_busy
                        && !queued_for_room
                    {
                        queued_for_room = true;
                        to_spawn.push((
                            mr.config.clone(),
                            z.clone(),
                            req,
                            reading.live_vwc(),
                            effective_shadow,
                        ));
                    }

                    mr.last_evals.insert(z.id, ev);
                }

                mr.last_hard_stop = hard_stop;
                mr.last_alerts = alerts;
                mr.last_remedy = heal_status.active_remedy;
            }
        }

        // Execute autonomous self-healing hardware commands outside lock
        for (room_id, shadow, act) in heal_commands {
            if shadow {
                info!(room = %room_id, code = act.code, "[SHADOW SELF-HEAL] {}", act.description);
                continue;
            }
            info!(room = %room_id, code = act.code, "[SELF-HEAL] {}", act.description);
            let res = match &act.command {
                HealCommand::SetSwitch { entity, on } => self.ha.set_switch(entity, *on).await,
                HealCommand::TriggerEntity { entity } => self.ha.trigger_entity(entity).await,
            };
            if let Err(e) = res {
                warn!(room = %room_id, code = act.code, "Self-heal command failed: {e}");
            }
        }

        // Dispatch outbound notifications outside lock
        for (svc, title, msg) in outbound_pushes {
            if let Err(e) = self.ha.send_notification(&svc, &title, &msg).await {
                warn!("Push notification via {svc} failed: {e}");
            }
        }

        // Spawn autonomous closed-loop chemistry tasks (pH Balance / pH Down / Core+Bloom EC boost / RO dilution)
        for (room_cfg, decision, ph_ent, ec_ent, shadow) in chem_to_spawn {
            let state_clone = Arc::clone(self);
            tokio::spawn(async move {
                state_clone
                    .run_chemistry_task(room_cfg, decision, ph_ent, ec_ent, shadow)
                    .await;
            });
        }

        // Spawn due shots (one per room per tick; shared-pump rooms serialize automatically inside Actuator)
        for (room_cfg, zone_cfg, req, vwc_before, shadow) in to_spawn {
            let state_clone = Arc::clone(self);
            tokio::spawn(async move {
                state_clone
                    .run_shot_task(
                        room_cfg,
                        zone_cfg,
                        req.phase,
                        req.reason,
                        req.duration_s,
                        req.target_ml,
                        req.is_rescue,
                        vwc_before,
                        shadow,
                    )
                    .await;
            });
        }

        self.broadcast_state().await;
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn run_shot_task(
        self: Arc<Self>,
        room_cfg: RoomConfig,
        zone_cfg: crate::model::ZoneConfig,
        phase: Phase,
        reason: String,
        duration_s: f64,
        target_ml: f64,
        is_rescue: bool,
        vwc_before: Option<f64>,
        shadow: bool,
    ) {
        let room_id = room_cfg.id.clone();
        let outcome = self
            .actuator
            .execute_shot(
                self.ha.as_ref(),
                &room_id,
                zone_cfg.id,
                &zone_cfg.name,
                &room_cfg.hardware.pump,
                room_cfg.self_heal.backup_pump.as_deref(),
                room_cfg.self_heal.pump_power_sensor.as_deref(),
                room_cfg.hardware.mainline.as_deref(),
                &zone_cfg.valve,
                phase,
                &reason,
                duration_s,
                target_ml,
                shadow,
                || None,
            )
            .await;

        let vwc_after = if let Some(eid) = zone_cfg.vwc_sensor.as_deref() {
            self.ha
                .read_entity(eid)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.as_f64())
        } else {
            None
        };

        let _ = self.store.record_shot(
            &room_id,
            zone_cfg.id,
            &zone_cfg.name,
            phase.label(),
            &reason,
            outcome.started_at,
            outcome.actual_duration_s,
            outcome.target_duration_s,
            outcome.delivered_ml,
            vwc_before,
            vwc_after,
            &outcome.status,
        );

        let mut push_fault = None;
        {
            let mut rooms = self.rooms.write().await;
            if let Some(mr) = rooms.get_mut(&room_id) {
                for note in &outcome.healed_notes {
                    let _ = self
                        .store
                        .record_event(&room_id, "heal", "ACTUATOR_HEALED", note);
                }
                if let Some(open_fault) = &outcome.zone_open_fault {
                    mr.runtime
                        .isolated_zones
                        .insert(zone_cfg.id, open_fault.clone());
                    let _ =
                        self.store
                            .record_event(&room_id, "warning", "ZONE_ISOLATED", open_fault);
                    if !shadow && let Some(svc) = &mr.config.alerts.notify_service {
                        push_fault = Some((
                            svc.clone(),
                            format!("Xylem Zone Isolated: {}", mr.config.name),
                            open_fault.clone(),
                        ));
                    }
                }
                if let Some(fault) = &outcome.valve_stuck_fault {
                    mr.runtime.latched_fault = Some(fault.clone());
                    let _ =
                        self.store
                            .record_event(&room_id, "critical", "VALVE_STUCK_OPEN", fault);
                    if !shadow && let Some(svc) = &mr.config.alerts.notify_service {
                        push_fault = Some((
                            svc.clone(),
                            format!("Xylem CRITICAL: {}", mr.config.name),
                            fault.clone(),
                        ));
                    }
                }
                let z_state = mr.runtime.zones.entry(zone_cfg.id).or_default();
                engine::record_shot_completed(
                    Utc::now(),
                    &mr.config,
                    phase,
                    is_rescue,
                    outcome.delivered_ml,
                    vwc_after,
                    z_state,
                );
                let _ = self.store.save_runtime(&room_id, &mr.runtime);
            }
        }

        if let Some((svc, title, msg)) = push_fault {
            let _ = self.ha.send_notification(&svc, &title, &msg).await;
        }

        self.broadcast_state().await;
    }

    pub async fn run_chemistry_task(
        self: Arc<Self>,
        room_cfg: RoomConfig,
        decision: ChemistryDecision,
        ph_ent: Option<String>,
        ec_ent: Option<String>,
        shadow: bool,
    ) {
        let room_id = room_cfg.id.clone();
        let outcome = self
            .chemistry
            .execute_decision(
                self.ha.as_ref(),
                &self.actuator,
                &room_cfg,
                decision,
                ph_ent.as_deref(),
                ec_ent.as_deref(),
                shadow,
                None,
            )
            .await;

        let severity = if outcome.success { "heal" } else { "warning" };
        let _ = self
            .store
            .record_event(&room_id, severity, outcome.code, &outcome.summary);

        let mut push_msg = None;
        {
            let mut rooms = self.rooms.write().await;
            if let Some(mr) = rooms.get_mut(&room_id) {
                for (pid, ml_used) in &outcome.dosed_pumps {
                    if let Some(p) = mr.config.chemistry.pumps.iter_mut().find(|p| &p.id == pid) {
                        p.stock_remaining_ml = (p.stock_remaining_ml - ml_used).max(0.0);
                    }
                }
                if let Some(learned) = outcome.updated_ml_per_01_ph {
                    mr.runtime.learned_ml_per_01_ph = Some(learned);
                }
                if let Some(lock_reason) = outcome.lock_ph_doser {
                    mr.runtime.ph_doser_locked = Some(lock_reason);
                }
                if outcome.reset_ph_episode {
                    mr.runtime.ph_tries_this_episode = 0;
                } else if outcome.code.starts_with("PH_") {
                    mr.runtime.ph_tries_this_episode += 1;
                }
                if outcome.reset_ec_episode {
                    mr.runtime.ec_tries_this_episode = 0;
                } else if outcome.code.starts_with("EC_") {
                    mr.runtime.ec_tries_this_episode += 1;
                }
                let _ = self.store.save_room(&mr.config, &mr.runtime);
                if !shadow && let Some(svc) = &mr.config.alerts.notify_service {
                    push_msg = Some((
                        svc.clone(),
                        format!("Xylem Chemistry: {}", mr.config.name),
                        outcome.summary.clone(),
                    ));
                }
            }
        }

        if let Some((svc, title, msg)) = push_msg {
            let _ = self.ha.send_notification(&svc, &title, &msg).await;
        }
        self.broadcast_state().await;
    }
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(api_health))
        .route("/api/state", get(api_state))
        .route("/api/stream", get(api_ws))
        .route("/api/preview", post(api_preview))
        .route("/api/rooms/{id}", put(api_put_room).delete(api_delete_room))
        .route("/api/rooms/{id}/toggle", post(api_toggle_room))
        .route("/api/rooms/{id}/stage", post(api_set_stage))
        .route("/api/rooms/{id}/shot", post(api_manual_shot))
        .route("/api/rooms/{id}/stop", post(api_stop_room))
        .route("/api/rooms/{id}/clear-fault", post(api_clear_fault))
        .route("/api/rooms/{id}/dose", post(api_manual_dose))
        .route("/api/rooms/{id}/auto-trim", post(api_trigger_trim_now))
        .route("/api/rooms/{id}/unlock-ph", post(api_unlock_ph))
        .route("/api/rooms/{id}/history", get(api_room_history))
        .route("/api/events/{id}/ack", post(api_ack_event))
        .route("/api/ha/entities", get(api_ha_entities))
        .route("/api/ha/auto-import", post(api_ha_auto_import))
        .fallback(static_handler)
        .layer(CorsLayer::permissive())
        .with_state(state)
}

async fn api_health() -> Json<Value> {
    Json(json!({ "ok": true, "service": "xylem", "version": env!("CARGO_PKG_VERSION") }))
}

async fn api_state(State(st): State<Arc<AppState>>) -> Json<SystemSnapshot> {
    Json(st.build_snapshot().await)
}

async fn api_preview(Json(cfg): Json<RoomConfig>) -> Json<CurvePreview> {
    Json(simulate_24h(&cfg))
}

async fn api_put_room(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(mut cfg): Json<RoomConfig>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    cfg.id = id.clone();
    if let Err(msg) = cfg.validate() {
        return Err((StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))));
    }

    {
        let mut rooms = st.rooms.write().await;
        let existing_rt = rooms
            .get(&id)
            .map(|r| r.runtime.clone())
            .unwrap_or_default();
        if let Err(e) = st.store.save_room(&cfg, &existing_rt) {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": e.to_string() })),
            ));
        }
        let _ = st.store.record_event(
            &id,
            "info",
            "CONFIG_SAVED",
            &format!(
                "Saved configuration for '{}' (stage {:?})",
                cfg.name, cfg.strategy.stage
            ),
        );
        rooms.insert(
            id.clone(),
            ManagedRoom {
                config: cfg,
                runtime: existing_rt,
                last_evals: BTreeMap::new(),
                last_hard_stop: None,
                last_alerts: Vec::new(),
                last_remedy: None,
            },
        );
    }

    st.tick_once(false).await;
    Ok(Json(json!({ "ok": true, "id": id })))
}

async fn api_delete_room(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Json<Value> {
    st.actuator.cancel_room(&id).await;
    st.rooms.write().await.remove(&id);
    let _ = st.store.delete_room(&id);
    st.broadcast_state().await;
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ToggleReq {
    enabled: bool,
}

async fn api_toggle_room(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ToggleReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if !req.enabled {
        st.actuator.cancel_room(&id).await;
    }
    {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        mr.config.enabled = req.enabled;
        let _ = st.store.save_room(&mr.config, &mr.runtime);
        let _ = st.store.record_event(
            &id,
            "info",
            if req.enabled { "ROOM_ON" } else { "ROOM_OFF" },
            &format!(
                "Master switch turned {}",
                if req.enabled { "ON" } else { "OFF" }
            ),
        );
    }
    st.tick_once(false).await;
    Ok(Json(json!({ "ok": true, "enabled": req.enabled })))
}

#[derive(Deserialize)]
struct StageReq {
    stage: StagePreset,
}

async fn api_set_stage(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<StageReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        mr.config.strategy = AthenaStrategy::for_stage(req.stage);
        let _ = st.store.save_room(&mr.config, &mr.runtime);
        let _ = st.store.record_event(
            &id,
            "info",
            "STAGE_CHANGED",
            &format!("Switched preset stage to {:?}", req.stage),
        );
    }
    st.tick_once(false).await;
    Ok(Json(json!({ "ok": true })))
}

#[derive(Deserialize)]
struct ManualShotReq {
    zone_id: u32,
    duration_s: Option<f64>,
}

async fn api_manual_shot(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ManualShotReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if st.actuator.is_room_busy(&id).await {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": "A shot is already running in this room" })),
        ));
    }
    let (room_cfg, zone_cfg, dur_s, ml, shadow) = {
        let rooms = st.rooms.read().await;
        let Some(mr) = rooms.get(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        if let Some(HardStop::HardwareFault { reason, .. }) = &mr.last_hard_stop {
            return Err((
                StatusCode::CONFLICT,
                Json(json!({ "error": format!("Clear hardware fault first: {reason}") })),
            ));
        }
        let Some(z) = mr
            .config
            .hardware
            .zones
            .iter()
            .find(|z| z.id == req.zone_id)
            .cloned()
        else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Zone not found" })),
            ));
        };
        let default_s = mr
            .config
            .shot_seconds(mr.config.strategy.p1_shot_pct, z.flow_multiplier);
        let dur_s = req
            .duration_s
            .unwrap_or(default_s)
            .clamp(1.0, mr.config.hardware.max_shot_sec as f64);
        let ml_per_s = (mr.config.flow_lph_per_plant * z.flow_multiplier * 1000.0) / 3600.0;
        let ml = dur_s * ml_per_s;
        let shadow = st.global_shadow || mr.config.shadow;
        (mr.config.clone(), z, dur_s, ml, shadow)
    };

    let vwc_before = if let Some(eid) = zone_cfg.vwc_sensor.as_deref() {
        st.ha_states.read().await.get(eid).and_then(|s| s.as_f64())
    } else {
        None
    };

    let reason = if (dur_s - 5.0).abs() < 0.1 {
        "5s valve test".to_string()
    } else {
        format!("Manual shot ({:.0}s)", dur_s)
    };

    info!(room = %id, zone = %zone_cfg.name, dur_s, "Starting manual shot");
    let st_clone = Arc::clone(&st);
    tokio::spawn(async move {
        st_clone
            .run_shot_task(
                room_cfg,
                zone_cfg,
                Phase::P2Maintain,
                reason,
                dur_s,
                ml,
                false,
                vwc_before,
                shadow,
            )
            .await;
    });

    Ok(Json(
        json!({ "ok": true, "duration_s": dur_s, "target_ml": ml }),
    ))
}

async fn api_stop_room(State(st): State<Arc<AppState>>, Path(id): Path<String>) -> Json<Value> {
    st.actuator.cancel_room(&id).await;
    let _ = st
        .store
        .record_event(&id, "warning", "MANUAL_STOP", "Operator pressed Stop Now");
    st.broadcast_state().await;
    Json(json!({ "ok": true }))
}

async fn api_clear_fault(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        mr.runtime.latched_fault = None;
        mr.runtime.ph_doser_locked = None;
        mr.runtime.ph_tries_this_episode = 0;
        mr.runtime.ec_tries_this_episode = 0;
        mr.runtime.isolated_zones.clear();
        st.healer.lock().await.reset_room(&id);
        let _ = st.store.save_runtime(&id, &mr.runtime);
        let _ = st.store.record_event(
            &id,
            "info",
            "FAULT_CLEARED",
            "Operator cleared latched faults and re-enabled isolated zones",
        );
    }
    st.tick_once(false).await;
    Ok(Json(json!({ "ok": true })))
}

async fn api_ack_event(State(st): State<Arc<AppState>>, Path(event_id): Path<i64>) -> Json<Value> {
    let _ = st.store.ack_event(event_id);
    st.broadcast_state().await;
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ManualDoseReq {
    pump_id: String,
    ml: f64,
}

async fn api_manual_dose(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ManualDoseReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let ml = req.ml.clamp(0.5, 2500.0);
    let (pump, shadow, room_name) = {
        let rooms = st.rooms.read().await;
        let Some(mr) = rooms.get(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        let Some(p) = mr
            .config
            .chemistry
            .pumps
            .iter()
            .find(|p| p.id == req.pump_id)
            .cloned()
        else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Peristaltic pump not found" })),
            ));
        };
        (
            p,
            st.global_shadow || mr.config.shadow,
            mr.config.name.clone(),
        )
    };

    if !shadow
        && let Err(e) = ChemistryEngine::dose_peri_pump(
            st.ha.as_ref(),
            &pump,
            ml,
            std::time::Duration::from_millis(300),
        )
        .await
    {
        return Err((
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": e.to_string() })),
        ));
    }

    {
        let mut rooms = st.rooms.write().await;
        if let Some(mr) = rooms.get_mut(&id) {
            if let Some(p) = mr
                .config
                .chemistry
                .pumps
                .iter_mut()
                .find(|p| p.id == pump.id)
            {
                p.stock_remaining_ml = (p.stock_remaining_ml - ml).max(0.0);
            }
            let _ = st.store.save_room(&mr.config, &mr.runtime);
        }
    }

    let _ = st.store.record_event(
        &id,
        "heal",
        "MANUAL_DOSE",
        &format!(
            "{}Dosed {ml:.1} mL of {} in {room_name}",
            if shadow { "[Shadow] " } else { "" },
            pump.name
        ),
    );
    st.broadcast_state().await;
    Ok(Json(json!({ "ok": true, "ml": ml })))
}

async fn api_trigger_trim_now(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    if st.chemistry.is_busy(&id).await {
        return Err((
            StatusCode::CONFLICT,
            Json(json!({ "error": "Chemistry job already running" })),
        ));
    }
    let ha_states = st.ha_states.read().await.clone();
    let (room_cfg, decision, ph_ent, ec_ent, shadow) = {
        let rooms = st.rooms.read().await;
        let Some(mr) = rooms.get(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        let ph = resolve_probe(
            mr.config.alerts.feed_ph.as_ref().map(|b| b.entity.as_str()),
            mr.config.self_heal.backup_feed_ph.as_deref(),
            3.0,
            10.5,
            &ha_states,
        )
        .map(|(v, _)| v);
        let ec = resolve_probe(
            mr.config.alerts.feed_ec.as_ref().map(|b| b.entity.as_str()),
            mr.config.self_heal.backup_feed_ec.as_deref(),
            0.05,
            15.0,
            &ha_states,
        )
        .map(|(v, _)| v);
        let tank_pct = mr
            .config
            .alerts
            .tank_level_sensor
            .as_deref()
            .and_then(|eid| ha_states.get(eid))
            .and_then(|s| s.as_f64());

        let Some(dec) = st
            .chemistry
            .evaluate_tank_need(&mr.config, &mr.runtime, ph, ec, tank_pct, Utc::now(), 0)
            .await
        else {
            return Ok(Json(json!({
                "ok": true,
                "action": "none",
                "message": "Tank pH and EC are already inside target bands"
            })));
        };
        let ph_e = mr.config.alerts.feed_ph.as_ref().map(|b| b.entity.clone());
        let ec_e = mr.config.alerts.feed_ec.as_ref().map(|b| b.entity.clone());
        (
            mr.config.clone(),
            dec,
            ph_e,
            ec_e,
            st.global_shadow || mr.config.shadow,
        )
    };

    let st_clone = Arc::clone(&st);
    tokio::spawn(async move {
        st_clone
            .run_chemistry_task(room_cfg, decision, ph_ent, ec_ent, shadow)
            .await;
    });

    Ok(Json(json!({ "ok": true, "action": "started" })))
}

async fn api_unlock_ph(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        mr.runtime.ph_doser_locked = None;
        mr.runtime.ph_tries_this_episode = 0;
        let _ = st.store.save_runtime(&id, &mr.runtime);
        let _ = st.store.record_event(
            &id,
            "info",
            "PH_UNLOCKED",
            "Operator unlocked closed-loop pH Autopilot",
        );
    }
    st.broadcast_state().await;
    Ok(Json(json!({ "ok": true })))
}

async fn api_ha_auto_import(State(st): State<Arc<AppState>>) -> Json<Value> {
    let states = st.ha_states.read().await.clone();
    let discovered = auto_discover_rooms_from_ha(&states);
    let mut imported_ids = Vec::new();
    {
        let mut rooms = st.rooms.write().await;
        for cfg in discovered {
            let id = cfg.id.clone();
            let rt = rooms
                .get(&id)
                .map(|r| r.runtime.clone())
                .unwrap_or_default();
            let _ = st.store.save_room(&cfg, &rt);
            let _ = st.store.record_event(
                &id,
                "heal",
                "AUTO_DISCOVERED",
                &format!(
                    "Auto-imported '{}' hardware, probes & Athena peristaltic pumps from Home Assistant",
                    cfg.name
                ),
            );
            rooms.insert(
                id.clone(),
                ManagedRoom {
                    config: cfg,
                    runtime: rt,
                    last_evals: BTreeMap::new(),
                    last_hard_stop: None,
                    last_alerts: Vec::new(),
                    last_remedy: None,
                },
            );
            imported_ids.push(id);
        }
    }
    st.tick_once(false).await;
    Json(json!({ "ok": true, "imported": imported_ids }))
}

#[derive(Deserialize)]
struct HistoryQuery {
    hours: Option<i64>,
}

#[derive(Serialize)]
struct RoomHistoryResponse {
    samples: Vec<SamplePoint>,
    shots: Vec<ShotRecord>,
}

async fn api_room_history(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> Json<RoomHistoryResponse> {
    let hours = q.hours.unwrap_or(24);
    Json(RoomHistoryResponse {
        samples: st.store.history_samples(&id, hours).unwrap_or_default(),
        shots: st.store.recent_shots(&id, 100).unwrap_or_default(),
    })
}

#[derive(Serialize)]
struct EntitiesResponse {
    entities: Vec<EntityPickerItem>,
    notify_services: Vec<String>,
}

async fn api_ha_entities(State(st): State<Arc<AppState>>) -> Json<EntitiesResponse> {
    let map = st.ha_states.read().await;
    let mut entities: Vec<EntityPickerItem> = map
        .values()
        .filter_map(|e| {
            let dom = e.entity_id.split('.').next()?.to_string();
            if !matches!(
                dom.as_str(),
                "switch"
                    | "valve"
                    | "input_boolean"
                    | "sensor"
                    | "binary_sensor"
                    | "button"
                    | "input_button"
                    | "number"
                    | "input_number"
                    | "script"
            ) {
                return None;
            }
            Some(EntityPickerItem {
                entity_id: e.entity_id.clone(),
                domain: dom,
                friendly_name: e.friendly_name(),
                state: e.state.clone(),
                unit: e.unit(),
            })
        })
        .collect();
    entities.sort_by(|a, b| a.entity_id.cmp(&b.entity_id));
    let notify_services = st.ha.list_services().await.unwrap_or_default();
    Json(EntitiesResponse {
        entities,
        notify_services,
    })
}

async fn api_ws(ws: WebSocketUpgrade, State(st): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_ws(socket, st))
}

async fn handle_ws(mut socket: WebSocket, st: Arc<AppState>) {
    let mut rx = st.tx.subscribe();
    if let Ok(initial) = serde_json::to_string(&st.build_snapshot().await)
        && socket.send(Message::Text(initial.into())).await.is_err()
    {
        return;
    }
    while let Ok(msg) = rx.recv().await {
        if socket.send(Message::Text(msg.into())).await.is_err() {
            break;
        }
    }
}

async fn static_handler(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let candidate = if path.is_empty() { "index.html" } else { path };

    if let Some(file) = WebAssets::get(candidate) {
        let mime = mime_guess::from_path(candidate).first_or_octet_stream();
        return (
            [(header::CONTENT_TYPE, mime.as_ref())],
            file.data.into_owned(),
        )
            .into_response();
    }

    if let Some(index) = WebAssets::get("index.html") {
        return (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            index.data.into_owned(),
        )
            .into_response();
    }

    (StatusCode::NOT_FOUND, "UI assets not built").into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ha::DemoHaClient;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[tokio::test]
    async fn full_api_and_embedded_ui_roundtrip() {
        let store = Arc::new(Store::open(":memory:").unwrap());
        let ha: Arc<dyn HaBackend> = Arc::new(DemoHaClient::new_seeded());
        let (tx, _) = broadcast::channel(16);
        let st = Arc::new(AppState {
            global_shadow: true,
            store,
            ha,
            actuator: Arc::new(Actuator::new()),
            chemistry: Arc::new(ChemistryEngine::new()),
            safety: Mutex::new(SafetyMonitor::default()),
            healer: Mutex::new(SelfHealer::default()),
            rooms: RwLock::new(BTreeMap::new()),
            ha_states: RwLock::new(HashMap::new()),
            tx,
        });
        st.tick_once(false).await;

        let app = build_router(Arc::clone(&st));

        // 1. Healthcheck
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // 2. Embedded index.html
        let res_ui = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res_ui.status(), StatusCode::OK);

        // 3. Create room via PUT /api/rooms/f2 — stays enabled (never disarms!)
        let cfg = crate::seed_demo_room();
        let res_put = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/rooms/f2")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&cfg).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_put.status(), StatusCode::OK);

        let snap = st.build_snapshot().await;
        assert_eq!(snap.rooms.len(), 1);
        assert!(snap.rooms[0].config.enabled);

        // 4. Switch preset stage to Stretch
        let res_stage = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/rooms/f2/stage")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"stage":"stretch"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_stage.status(), StatusCode::OK);
        assert_eq!(
            st.build_snapshot().await.rooms[0].config.strategy.stage,
            StagePreset::Stretch
        );
    }
}
