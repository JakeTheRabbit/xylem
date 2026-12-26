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
use crate::brain::{BRAIN_CONFIG_KEY, BrainEngine, default_playbook_md, is_shipped_playbook};
use crate::chemistry::{ActiveChemistryJob, ChemistryEngine, auto_discover_rooms_from_ha};
use crate::engine::{self, SensorReading, ZoneEvaluation};
use crate::ha::{EntityPickerItem, HaBackend, HaEntityState};
use crate::model::{
    AthenaStrategy, AutonomyMode, BrainConfigView, BrainRunRecord, CurvePreview, Phase, RoomConfig,
    RoomRuntimeState, StagePreset, ZoneRuntimeState, simulate_24h,
};
use crate::safety::{ActiveAlert, HardStop, SafetyMonitor, read_zone_vwc, resolve_probe};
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
}

pub struct AppState {
    pub global_shadow: bool,
    pub store: Arc<Store>,
    pub ha: Arc<dyn HaBackend>,
    pub actuator: Arc<Actuator>,
    pub chemistry: Arc<ChemistryEngine>,
    pub brain: Arc<BrainEngine>,
    pub safety: Mutex<SafetyMonitor>,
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
    pub active_chemistry: Option<ActiveChemistryJob>,
    pub latest_brain_run: Option<BrainRunRecord>,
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
    pub brain_configured: bool,
    pub now_utc: String,
    pub rooms: Vec<RoomLiveView>,
}

impl AppState {
    pub async fn build_snapshot(&self) -> SystemSnapshot {
        let ha_states = self.ha_states.read().await;
        let active_shots = self.actuator.active_shots_snapshot().await;
        let rooms_guard = self.rooms.read().await;
        let brain_cfg = BrainEngine::load_config(&self.store);
        let recent_brain = self.store.recent_brain_runs(25).unwrap_or_default();

        let mut rooms_out = Vec::with_capacity(rooms_guard.len());
        for (id, mr) in rooms_guard.iter() {
            let cfg = &mr.config;
            let active_shot = active_shots.iter().find(|s| &s.room_id == id).cloned();
            let resolved_ec = resolve_probe(
                cfg.alerts.feed_ec.as_ref().map(|b| b.entity.as_str()),
                cfg.alerts.backup_feed_ec.as_deref(),
                0.05,
                15.0,
                &ha_states,
            );
            let resolved_ph = resolve_probe(
                cfg.alerts.feed_ph.as_ref().map(|b| b.entity.as_str()),
                cfg.alerts.backup_feed_ph.as_deref(),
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
                let reading = read_zone_vwc(z.vwc_sensor.as_deref(), &ha_states);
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
            let latest_brain_run = recent_brain
                .iter()
                .find(|r| r.room_id.as_deref() == Some(id.as_str()))
                .cloned();
            rooms_out.push(RoomLiveView {
                config: cfg.clone(),
                effective_shadow: self.global_shadow || cfg.shadow,
                hard_stop: mr.last_hard_stop.clone(),
                active_chemistry,
                latest_brain_run,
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
            brain_configured: !brain_cfg.api_key.trim().is_empty(),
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

    /// Runs one deterministic Spinal Cord pass: refreshes HA states, checks the 3 Hard Stops,
    /// emits non-blocking alerts (waking the Brain asynchronously when configured), evaluates
    /// Athena P1/P2/P3 per zone, and spawns due shots.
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
        let brain_cfg = BrainEngine::load_config(&self.store);
        let brain_can_wake =
            brain_cfg.enabled && brain_cfg.wake_on_alerts && !brain_cfg.api_key.trim().is_empty();

        let mut to_spawn = Vec::new();
        let mut outbound_pushes: Vec<(String, String, String)> = Vec::new();
        let mut brain_wakes: Vec<(String, String, String)> = Vec::new();

        {
            let mut rooms = self.rooms.write().await;
            let mut safety = self.safety.lock().await;

            for (room_id, mr) in rooms.iter_mut() {
                let effective_shadow = self.global_shadow || mr.config.shadow;
                let prev_fault = mr.runtime.latched_fault.clone();

                let hard_stop =
                    safety.check_hard_stop(&mr.config, &mut mr.runtime, &ha_states, now);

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

                // Non-blocking alerts (never veto watering)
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

                if alerts.is_empty() {
                    self.brain.alerts_cleared(room_id).await;
                }
                if brain_can_wake && !alerts.is_empty() {
                    let alert_codes: Vec<&str> = alerts.iter().map(|a| a.code).collect();
                    let wake_key = format!("{room_id}:{}", alert_codes.join(","));
                    if self
                        .brain
                        .should_wake(&wake_key, brain_cfg.wake_debounce_min, now)
                        .await
                    {
                        let summary = alerts
                            .iter()
                            .map(|a| format!("[{}] {}", a.code, a.message))
                            .collect::<Vec<_>>()
                            .join("\n");
                        brain_wakes.push((
                            room_id.clone(),
                            format!("alert:{}", alert_codes.join(",")),
                            format!(
                                "These alerts are active in {} ({}). Find the cause, fix it if you are allowed to, and answer in the playbook's format:\n{summary}",
                                mr.config.name, room_id
                            ),
                        ));
                    }
                }

                let clock = engine::now_photoperiod(&mr.config);
                let room_busy = self.actuator.is_room_busy(room_id).await;
                let chem_busy = self.chemistry.is_busy(room_id).await;
                let mut queued_for_room = false;

                for z in &mr.config.hardware.zones {
                    let reading = read_zone_vwc(z.vwc_sensor.as_deref(), &ha_states);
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
                    if z_state.grow_day_key != prev_day {
                        let _ = self.store.save_runtime(room_id, &mr.runtime);
                    }

                    if let Some(stop) = &hard_stop {
                        ev.status_line = stop.summary();
                        ev.fire = None;
                    } else if chem_busy {
                        ev.status_line = "Waiting briefly: tank dosing & recirculating".into();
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
            }
        }

        for (svc, title, msg) in outbound_pushes {
            if let Err(e) = self.ha.send_notification(&svc, &title, &msg).await {
                warn!("Push notification via {svc} failed: {e}");
            }
        }

        for (room_id, trigger, prompt) in brain_wakes {
            let st_clone = Arc::clone(self);
            tokio::spawn(async move {
                if let Err(e) = st_clone
                    .brain
                    .run_agent(&st_clone, Some(&room_id), &trigger, &prompt)
                    .await
                {
                    warn!(room = %room_id, trigger = %trigger, "Auto Brain wake failed: {e}");
                }
            });
        }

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
                room_cfg.hardware.backup_pump.as_deref(),
                room_cfg.hardware.pump_power_sensor.as_deref(),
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
                        .record_event(&room_id, "info", "ACTUATOR_RETRY", note);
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
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/api/health", get(api_health))
        .route("/api/state", get(api_state))
        .route("/api/stream", get(api_ws))
        .route("/api/preview", post(api_preview))
        .route("/api/rooms/{id}", put(api_put_room).delete(api_delete_room))
        .route("/api/rooms/{id}/toggle", post(api_toggle_room))
        .route("/api/rooms/{id}/autonomy", post(api_set_autonomy))
        .route("/api/rooms/{id}/stage", post(api_set_stage))
        .route("/api/rooms/{id}/shot", post(api_manual_shot))
        .route("/api/rooms/{id}/stop", post(api_stop_room))
        .route("/api/rooms/{id}/clear-fault", post(api_clear_fault))
        .route("/api/rooms/{id}/dose", post(api_manual_dose))
        .route("/api/rooms/{id}/history", get(api_room_history))
        .route("/api/brain", get(api_get_brain))
        .route("/api/brain/config", put(api_put_brain_config))
        .route("/api/brain/chat", post(api_brain_chat))
        .route("/api/brain/wake/{id}", post(api_brain_wake))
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
struct AutonomyReq {
    mode: AutonomyMode,
}

async fn api_set_autonomy(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<AutonomyReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        mr.config.autonomy = req.mode;
        let _ = st.store.save_room(&mr.config, &mr.runtime);
        let _ = st.store.record_event(
            &id,
            "brain",
            "AUTONOMY_CHANGED",
            &format!("Frontier Brain autonomy set to {}", req.mode.as_str()),
        );
    }
    st.broadcast_state().await;
    Ok(Json(json!({ "ok": true, "mode": req.mode.as_str() })))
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
        mr.runtime.isolated_zones.clear();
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
    with_recirc: Option<bool>,
}

async fn api_manual_dose(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(req): Json<ManualDoseReq>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    // In its own task, so closing the page mid-dose cannot leave the mix pump running.
    tokio::spawn(manual_dose(st, id, req)).await.map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?
}

async fn manual_dose(
    st: Arc<AppState>,
    id: String,
    req: ManualDoseReq,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let (room_cfg, shadow, already_dosed) = {
        let mut rooms = st.rooms.write().await;
        let Some(mr) = rooms.get_mut(&id) else {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "Room not found" })),
            ));
        };
        let day_key = engine::now_photoperiod(&mr.config).grow_day_key;
        if mr.runtime.daily_dose_day_key != day_key {
            mr.runtime.daily_dose_day_key = day_key;
            mr.runtime.daily_dosed_ml.clear();
        }
        let dosed = mr
            .runtime
            .daily_dosed_ml
            .get(&req.pump_id)
            .copied()
            .unwrap_or(0.0);
        (
            mr.config.clone(),
            st.global_shadow || mr.config.shadow,
            dosed,
        )
    };

    let report = st
        .chemistry
        .dose_pump_with_recirc(
            st.ha.as_ref(),
            &st.actuator,
            &room_cfg,
            &req.pump_id,
            req.ml,
            already_dosed,
            req.with_recirc.unwrap_or(true),
            shadow,
            None,
        )
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": e.to_string() })),
            )
        })?;

    if !report.shadow {
        let mut rooms = st.rooms.write().await;
        if let Some(mr) = rooms.get_mut(&id) {
            *mr.runtime
                .daily_dosed_ml
                .entry(req.pump_id.clone())
                .or_insert(0.0) += report.ml_dosed;
            if let Some(p) = mr
                .config
                .chemistry
                .pumps
                .iter_mut()
                .find(|p| p.id == req.pump_id)
            {
                p.stock_remaining_ml = (p.stock_remaining_ml - report.ml_dosed).max(0.0);
            }
            let _ = st.store.save_room(&mr.config, &mr.runtime);
        }
    }

    let _ = st
        .store
        .record_event(&id, "info", "MANUAL_DOSE", &report.summary);
    st.broadcast_state().await;
    Ok(Json(json!({ "ok": true, "report": report })))
}

#[derive(Serialize)]
struct BrainStateResponse {
    config: BrainConfigView,
    runs: Vec<BrainRunRecord>,
    default_playbook_md: String,
}

async fn api_get_brain(State(st): State<Arc<AppState>>) -> Json<BrainStateResponse> {
    let cfg = BrainEngine::load_config(&st.store);
    let runs = st.store.recent_brain_runs(40).unwrap_or_default();
    Json(BrainStateResponse {
        config: cfg.to_view(),
        runs,
        default_playbook_md: default_playbook_md(),
    })
}

#[derive(Deserialize)]
struct BrainConfigUpdate {
    enabled: bool,
    provider: String,
    model: String,
    base_url: String,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    clear_api_key: bool,
    playbook_md: String,
    /// Left out by an older page: the saved notes stay as they are.
    #[serde(default)]
    site_notes_md: Option<String>,
    wake_on_alerts: bool,
    wake_debounce_min: u32,
}

async fn api_put_brain_config(
    State(st): State<Arc<AppState>>,
    Json(req): Json<BrainConfigUpdate>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mut cfg = BrainEngine::load_config(&st.store);
    cfg.enabled = req.enabled;
    cfg.provider = if req.provider == "openai_compatible" {
        "openai_compatible".into()
    } else {
        "anthropic".into()
    };
    cfg.model = if req.model.trim().is_empty() {
        if cfg.provider == "openai_compatible" {
            "gpt-4.1".into()
        } else {
            "claude-sonnet-4-5".into()
        }
    } else {
        req.model.trim().to_string()
    };
    cfg.base_url = req.base_url.trim().to_string();
    if req.clear_api_key {
        cfg.api_key.clear();
    } else if let Some(k) = req.api_key.as_deref().map(str::trim)
        && !k.is_empty()
    {
        cfg.api_key = k.to_string();
    }
    // An unedited playbook is stored blank, so it always follows the one this version ships.
    cfg.playbook_md = if is_shipped_playbook(&req.playbook_md) {
        String::new()
    } else {
        req.playbook_md
    };
    if let Some(notes) = req.site_notes_md {
        cfg.site_notes_md = notes.trim().to_string();
    }
    cfg.wake_on_alerts = req.wake_on_alerts;
    cfg.wake_debounce_min = req.wake_debounce_min.clamp(1, 240);

    st.store.set_setting(BRAIN_CONFIG_KEY, &cfg).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    st.broadcast_state().await;
    let cfg = BrainEngine::load_config(&st.store);
    Ok(Json(json!({ "ok": true, "config": cfg.to_view() })))
}

#[derive(Deserialize)]
struct BrainChatReq {
    room_id: Option<String>,
    message: String,
}

/// Runs the Brain in its own task. A dose holds a pump on for minutes, and a browser that closes
/// must not drop the run half way and leave the pump running or the room locked.
async fn run_brain_detached(
    st: Arc<AppState>,
    room_id: Option<String>,
    trigger: &'static str,
    prompt: String,
) -> anyhow::Result<BrainRunRecord> {
    tokio::spawn(async move {
        st.brain
            .run_agent(&st, room_id.as_deref(), trigger, &prompt)
            .await
    })
    .await?
}

async fn api_brain_chat(
    State(st): State<Arc<AppState>>,
    Json(req): Json<BrainChatReq>,
) -> Result<Json<BrainRunRecord>, (StatusCode, Json<Value>)> {
    if req.message.trim().is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "Message cannot be empty" })),
        ));
    }
    let rec = run_brain_detached(st, req.room_id, "user_chat", req.message.trim().to_string())
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(rec))
}

async fn api_brain_wake(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Result<Json<BrainRunRecord>, (StatusCode, Json<Value>)> {
    let prompt = format!(
        "Check room '{id}' from tank to drain: anything stopping water, the feed, the tank, every row's real watering and dryback against its stage, and the probes. Answer in the playbook's format."
    );
    let rec = run_brain_detached(st, Some(id), "manual_diagnose", prompt)
        .await
        .map_err(|e| {
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": e.to_string() })),
            )
        })?;
    Ok(Json(rec))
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
                "info",
                "AUTO_DISCOVERED",
                &format!(
                    "Auto-imported '{}' hardware, probes & Athena peristaltic pumps from Home Assistant (shadow + observe)",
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
    use axum::body::{Body, to_bytes};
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
            brain: Arc::new(BrainEngine::new()),
            safety: Mutex::new(SafetyMonitor::default()),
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

        // 3. Create room via PUT /api/rooms/f2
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

        // 4. Switch autonomy mode
        let res_auto = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/rooms/f2/autonomy")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"assisted"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_auto.status(), StatusCode::OK);
        assert_eq!(
            st.build_snapshot().await.rooms[0].config.autonomy,
            AutonomyMode::Assisted
        );

        // 5. Save brain config with secret key & verify GET /api/brain masks it
        let res_bc = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/api/brain/config")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::to_vec(&json!({
                            "enabled": true,
                            "provider": "anthropic",
                            "model": "claude-sonnet-4-5",
                            "base_url": "",
                            "api_key": "sk-ant-top-secret-4321",
                            "playbook_md": "# Custom Playbook",
                            "wake_on_alerts": true,
                            "wake_debounce_min": 10
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_bc.status(), StatusCode::OK);

        let res_get_bc = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/brain")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res_get_bc.status(), StatusCode::OK);
        let body = to_bytes(res_get_bc.into_body(), 1024 * 1024).await.unwrap();
        let body_str = String::from_utf8(body.to_vec()).unwrap();
        assert!(!body_str.contains("sk-ant-top-secret"));
        assert!(body_str.contains("...4321"));

        // 6. Switch preset stage to Stretch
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
