use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock};
use tokio::time::Instant;
use tracing::{error, info, warn};

use crate::ha::HaBackend;
use crate::model::Phase;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveShotInfo {
    pub room_id: String,
    pub zone_id: u32,
    pub zone_name: String,
    pub phase: Phase,
    pub reason: String,
    pub started_at: DateTime<Utc>,
    pub target_s: f64,
    pub elapsed_s: f64,
    pub target_ml: f64,
    pub shadow: bool,
}

#[derive(Debug, Clone)]
pub struct ShotOutcome {
    pub started_at: DateTime<Utc>,
    pub actual_duration_s: f64,
    pub target_duration_s: f64,
    pub delivered_ml: f64,
    pub status: String, // "ok" | "shadow" | "aborted" | "fault" | "zone_isolated"
    pub valve_stuck_fault: Option<String>,
    pub zone_open_fault: Option<String>,
    pub healed_notes: Vec<String>,
}

/// Coordinates pump locks across all rooms so zones sharing a pump execute sequentially,
/// and supports instant mid-shot cancellation on Master OFF, Hard Stop, or emergency Stop.
pub struct Actuator {
    pump_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    active_shots: RwLock<HashMap<String, ActiveShotInfo>>,
    cancel_flags: RwLock<HashMap<String, bool>>,
    /// Fast poll interval (250ms in production, 10ms in unit tests).
    pub poll_interval: Duration,
    /// Settle pause between opening valve and starting pump.
    pub valve_settle: Duration,
}

impl Actuator {
    pub fn new() -> Self {
        Self {
            pump_locks: Mutex::new(HashMap::new()),
            active_shots: RwLock::new(HashMap::new()),
            cancel_flags: RwLock::new(HashMap::new()),
            poll_interval: Duration::from_millis(250),
            valve_settle: Duration::from_millis(400),
        }
    }

    async fn pump_mutex(&self, pump_entity: &str) -> Arc<Mutex<()>> {
        let mut map = self.pump_locks.lock().await;
        map.entry(pump_entity.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    /// Acquires the same per-pump mutex used by irrigation shots so recirculation and watering
    /// never collide on shared main pumps.
    pub async fn lock_pump(&self, pump_entity: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.pump_mutex(pump_entity).await.lock_owned().await
    }

    pub async fn active_shots_snapshot(&self) -> Vec<ActiveShotInfo> {
        self.active_shots.read().await.values().cloned().collect()
    }

    pub async fn is_room_busy(&self, room_id: &str) -> bool {
        self.active_shots.read().await.contains_key(room_id)
    }

    pub async fn cancel_room(&self, room_id: &str) {
        self.cancel_flags
            .write()
            .await
            .insert(room_id.to_string(), true);
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn execute_shot<F>(
        &self,
        ha: &dyn HaBackend,
        room_id: &str,
        zone_id: u32,
        zone_name: &str,
        pump: &str,
        backup_pump: Option<&str>,
        pump_power_sensor: Option<&str>,
        mainline: Option<&str>,
        valve: &str,
        phase: Phase,
        reason: &str,
        target_s: f64,
        target_ml: f64,
        shadow: bool,
        abort_check: F,
    ) -> ShotOutcome
    where
        F: Fn() -> Option<String> + Send + Sync,
    {
        let lock = self.pump_mutex(pump).await;
        let _guard = lock.lock().await;
        let mut healed_notes = Vec::new();

        // Re-check abort condition right after acquiring shared pump mutex
        if let Some(why) = abort_check() {
            return ShotOutcome {
                started_at: Utc::now(),
                actual_duration_s: 0.0,
                target_duration_s: target_s,
                delivered_ml: 0.0,
                status: format!("cancelled before start ({why})"),
                valve_stuck_fault: None,
                zone_open_fault: None,
                healed_notes,
            };
        }

        self.cancel_flags
            .write()
            .await
            .insert(room_id.to_string(), false);

        let started_at = Utc::now();

        if shadow {
            info!(
                room = room_id,
                zone = zone_name,
                duration_s = target_s,
                ml = target_ml,
                "[SHADOW] simulated {} shot ({})",
                phase.label(),
                reason
            );
            return ShotOutcome {
                started_at,
                actual_duration_s: target_s,
                target_duration_s: target_s,
                delivered_ml: target_ml,
                status: "shadow".into(),
                valve_stuck_fault: None,
                zone_open_fault: None,
                healed_notes,
            };
        }

        // 1. Open zone valve with 3x self-healing retry (isolates ONLY this zone on persistent failure!)
        let mut valve_opened = false;
        let mut last_err = String::new();
        for attempt in 1..=3 {
            match ha.set_switch(valve, true).await {
                Ok(()) => {
                    valve_opened = true;
                    if attempt > 1 {
                        healed_notes.push(format!(
                            "Valve {valve} opened on retry #{attempt} after transient hiccup"
                        ));
                    }
                    break;
                }
                Err(e) => {
                    last_err = e.to_string();
                    tokio::time::sleep(self.valve_settle).await;
                }
            }
        }
        if !valve_opened {
            error!(
                room = room_id,
                valve, "Failed to open zone valve after 3 attempts: {last_err}"
            );
            let _ = ha.set_switch(valve, false).await;
            return ShotOutcome {
                started_at,
                actual_duration_s: 0.0,
                target_duration_s: target_s,
                delivered_ml: 0.0,
                status: "zone_isolated".into(),
                valve_stuck_fault: None,
                zone_open_fault: Some(format!(
                    "{zone_name} ({valve}) unreachable after 3 retries — isolated row so healthy rows keep watering"
                )),
                healed_notes,
            };
        }

        if let Some(ml_valve) = mainline.filter(|s| !s.trim().is_empty())
            && let Err(e) = ha.set_switch(ml_valve, true).await
        {
            error!(room = room_id, ml_valve, "Failed to open mainline: {e}");
            let _ = ha.set_switch(ml_valve, false).await;
            let _ = ha.set_switch(valve, false).await;
            return ShotOutcome {
                started_at,
                actual_duration_s: 0.0,
                target_duration_s: target_s,
                delivered_ml: 0.0,
                status: format!("error opening mainline: {e}"),
                valve_stuck_fault: None,
                zone_open_fault: None,
                healed_notes,
            };
        }

        tokio::time::sleep(self.valve_settle).await;

        // 2. Start pump (with automatic retry & failover to backup_pump if primary fails or draws < 5W!)
        let mut active_pump = pump.to_string();
        if let Err(e) = ha.set_switch(&active_pump, true).await {
            if let Some(bp) = backup_pump.map(str::trim).filter(|s| !s.is_empty())
                && ha.set_switch(bp, true).await.is_ok()
            {
                healed_notes.push(format!(
                    "Primary pump {pump} failed ({e}) — automatically failed over to backup pump {bp}"
                ));
                active_pump = bp.to_string();
            } else {
                error!(room = room_id, pump, "Failed to start pump: {e}");
                let _ = ha.set_switch(&active_pump, false).await;
                if let Some(ml_valve) = mainline.filter(|s| !s.trim().is_empty()) {
                    let _ = ha.set_switch(ml_valve, false).await;
                }
                let _ = ha.set_switch(valve, false).await;
                return ShotOutcome {
                    started_at,
                    actual_duration_s: 0.0,
                    target_duration_s: target_s,
                    delivered_ml: 0.0,
                    status: format!("error starting pump: {e}"),
                    valve_stuck_fault: None,
                    zone_open_fault: None,
                    healed_notes,
                };
            }
        } else if let Some(pwr_id) = pump_power_sensor.map(str::trim).filter(|s| !s.is_empty()) {
            // Optional zero-wattage check after settle
            tokio::time::sleep(self.valve_settle).await;
            if let Ok(Some(pwr_st)) = ha.read_entity(pwr_id).await
                && let Some(watts) = pwr_st.as_f64()
                && watts < 5.0
            {
                warn!(
                    room = room_id,
                    watts, "Pump switch ON but drawing < 5W — cycling pump"
                );
                let _ = ha.set_switch(&active_pump, false).await;
                tokio::time::sleep(self.valve_settle).await;
                let _ = ha.set_switch(&active_pump, true).await;
                tokio::time::sleep(self.valve_settle).await;
                let still_dead = ha
                    .read_entity(pwr_id)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|s| s.as_f64())
                    .map(|w| w < 5.0)
                    .unwrap_or(false);
                if still_dead {
                    if let Some(bp) = backup_pump.map(str::trim).filter(|s| !s.is_empty()) {
                        let _ = ha.set_switch(&active_pump, false).await;
                        if ha.set_switch(bp, true).await.is_ok() {
                            healed_notes.push(format!(
                                "Primary pump {pump} drew {watts:.1}W — failed over to backup pump {bp}"
                            ));
                            active_pump = bp.to_string();
                        }
                    } else {
                        healed_notes.push(format!(
                            "Pump {pump} cycled after low power ({watts:.1}W) — check breaker if pressure is low"
                        ));
                    }
                } else {
                    healed_notes.push(format!(
                        "Pump {pump} drew {watts:.1}W on first try — self-healed by cycling relay"
                    ));
                }
            }
        }

        let t0 = Instant::now();
        self.active_shots.write().await.insert(
            room_id.to_string(),
            ActiveShotInfo {
                room_id: room_id.to_string(),
                zone_id,
                zone_name: zone_name.to_string(),
                phase,
                reason: reason.to_string(),
                started_at,
                target_s,
                elapsed_s: 0.0,
                target_ml,
                shadow: false,
            },
        );

        let mut aborted_reason: Option<String> = None;
        loop {
            let elapsed = t0.elapsed().as_secs_f64();
            if elapsed >= target_s {
                break;
            }
            if let Some(info) = self.active_shots.write().await.get_mut(room_id) {
                info.elapsed_s = elapsed;
            }
            if *self
                .cancel_flags
                .read()
                .await
                .get(room_id)
                .unwrap_or(&false)
            {
                aborted_reason = Some("manual stop".into());
                break;
            }
            if let Some(why) = abort_check() {
                aborted_reason = Some(why);
                break;
            }
            let rem = Duration::from_secs_f64((target_s - elapsed).max(0.005));
            tokio::time::sleep(rem.min(self.poll_interval)).await;
        }

        let actual_s = t0.elapsed().as_secs_f64().min(target_s);
        self.active_shots.write().await.remove(room_id);

        // 3. Always stop pump FIRST, then close mainline & zone valve
        let _ = ha.set_switch(&active_pump, false).await;
        tokio::time::sleep(self.valve_settle / 2).await;
        if let Some(ml_valve) = mainline.filter(|s| !s.trim().is_empty()) {
            let _ = ha.set_switch(ml_valve, false).await;
        }
        let _ = ha.set_switch(valve, false).await;

        // 4. Read back valve state: 2 close retries + 1 rapid solenoid pulse-unseat before latching fault!
        tokio::time::sleep(self.valve_settle).await;
        let mut valve_stuck_fault = None;
        if let Ok(Some(st)) = ha.read_entity(valve).await
            && st.state.eq_ignore_ascii_case("on")
        {
            warn!(
                room = room_id,
                valve,
                "Valve still reads ON after close — attempting self-healing close & solenoid unseat"
            );
            let _ = ha.set_switch(valve, false).await;
            tokio::time::sleep(self.valve_settle).await;

            // If still ON, do 1 rapid ON->OFF unseat pulse (pump is already OFF so zero line pressure!)
            if let Ok(Some(st_mid)) = ha.read_entity(valve).await
                && st_mid.state.eq_ignore_ascii_case("on")
            {
                let _ = ha.set_switch(valve, true).await;
                tokio::time::sleep(self.valve_settle / 2).await;
                let _ = ha.set_switch(valve, false).await;
                tokio::time::sleep(self.valve_settle).await;
            }

            if let Ok(Some(st2)) = ha.read_entity(valve).await
                && st2.state.eq_ignore_ascii_case("on")
            {
                let msg = format!(
                    "Valve {valve} failed to close even after retry & unseat pulse (still reads ON)"
                );
                error!(room = room_id, "{msg}");
                valve_stuck_fault = Some(msg);
            } else {
                healed_notes.push(format!(
                    "Valve {valve} stuck ON initially — self-healed closed via retry/unseat pulse"
                ));
            }
        }

        let share = if target_s > 0.0 {
            (actual_s / target_s).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let delivered_ml = target_ml * share;

        let status = if valve_stuck_fault.is_some() {
            "fault".to_string()
        } else if let Some(why) = aborted_reason {
            format!("aborted ({why})")
        } else {
            "ok".to_string()
        };

        ShotOutcome {
            started_at,
            actual_duration_s: (actual_s * 10.0).round() / 10.0,
            target_duration_s: target_s,
            delivered_ml: (delivered_ml * 10.0).round() / 10.0,
            status,
            valve_stuck_fault,
            zone_open_fault: None,
            healed_notes,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ha::{DemoHaClient, HaEntityState};
    use async_trait::async_trait;
    use serde_json::json;

    struct StuckValveHa;

    #[async_trait]
    impl HaBackend for StuckValveHa {
        fn mode_label(&self) -> &'static str {
            "stuck_mock"
        }
        async fn fetch_all_states(&self) -> anyhow::Result<HashMap<String, HaEntityState>> {
            Ok(HashMap::new())
        }
        async fn read_entity(&self, entity_id: &str) -> anyhow::Result<Option<HaEntityState>> {
            Ok(Some(HaEntityState {
                entity_id: entity_id.into(),
                state: "on".into(), // Physically welded ON!
                attributes: json!({}),
                last_changed: String::new(),
                last_updated: String::new(),
            }))
        }
        async fn set_switch(&self, _entity_id: &str, _on: bool) -> anyhow::Result<()> {
            Ok(())
        }
        async fn trigger_entity(&self, _entity_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn set_number(&self, _entity_id: &str, _val: f64) -> anyhow::Result<()> {
            Ok(())
        }
        async fn send_notification(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn list_services(&self) -> anyhow::Result<Vec<String>> {
            Ok(Vec::new())
        }
        async fn fetch_history(
            &self,
            _entity_ids: &[String],
            hours: f64,
        ) -> anyhow::Result<serde_json::Value> {
            Ok(json!({ "window_hours": hours, "entities": {} }))
        }
    }

    #[tokio::test]
    async fn shot_opens_and_closes_cleanly_and_detects_stuck_valve() {
        let mut act = Actuator::new();
        act.poll_interval = Duration::from_millis(10);
        act.valve_settle = Duration::from_millis(5);

        let demo = DemoHaClient::new_seeded();
        let out = act
            .execute_shot(
                &demo,
                "f2",
                1,
                "Row 1",
                "switch.f2_main_pump",
                None,
                None,
                Some("switch.f2_mainline"),
                "switch.f2_row1",
                Phase::P1Ramp,
                "test",
                0.05,
                250.0,
                false,
                || None,
            )
            .await;
        assert_eq!(out.status, "ok");
        assert!(out.valve_stuck_fault.is_none());
        assert_eq!(
            demo.read_entity("switch.f2_main_pump")
                .await
                .unwrap()
                .unwrap()
                .state,
            "off"
        );
        assert_eq!(
            demo.read_entity("switch.f2_row1")
                .await
                .unwrap()
                .unwrap()
                .state,
            "off"
        );

        // Stuck valve must latch fault!
        let stuck = StuckValveHa;
        let out2 = act
            .execute_shot(
                &stuck,
                "f2",
                1,
                "Row 1",
                "switch.f2_main_pump",
                None,
                None,
                None,
                "switch.f2_row1",
                Phase::P1Ramp,
                "test",
                0.03,
                200.0,
                false,
                || None,
            )
            .await;
        assert_eq!(out2.status, "fault");
        assert!(out2.valve_stuck_fault.is_some());
    }
}
