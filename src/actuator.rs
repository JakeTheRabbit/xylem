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
    pub status: String, // "ok" | "shadow" | "aborted" | "fault"
    pub valve_stuck_fault: Option<String>,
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

        // Re-check abort condition right after acquiring shared pump mutex
        if let Some(why) = abort_check() {
            return ShotOutcome {
                started_at: Utc::now(),
                actual_duration_s: 0.0,
                target_duration_s: target_s,
                delivered_ml: 0.0,
                status: format!("cancelled before start ({why})"),
                valve_stuck_fault: None,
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
            };
        }

        // 1. Open zone valve (+ optional mainline) BEFORE starting pump
        if let Err(e) = ha.set_switch(valve, true).await {
            error!(room = room_id, valve, "Failed to open zone valve: {e}");
            let _ = ha.set_switch(valve, false).await;
            return ShotOutcome {
                started_at,
                actual_duration_s: 0.0,
                target_duration_s: target_s,
                delivered_ml: 0.0,
                status: format!("error opening valve: {e}"),
                valve_stuck_fault: None,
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
            };
        }

        tokio::time::sleep(self.valve_settle).await;

        // 2. Start pump
        if let Err(e) = ha.set_switch(pump, true).await {
            error!(room = room_id, pump, "Failed to start pump: {e}");
            let _ = ha.set_switch(pump, false).await;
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
            };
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
        let _ = ha.set_switch(pump, false).await;
        tokio::time::sleep(self.valve_settle / 2).await;
        if let Some(ml_valve) = mainline.filter(|s| !s.trim().is_empty()) {
            let _ = ha.set_switch(ml_valve, false).await;
        }
        let _ = ha.set_switch(valve, false).await;

        // 4. Read back valve state to guarantee physical closure
        tokio::time::sleep(self.valve_settle).await;
        let mut valve_stuck_fault = None;
        if let Ok(Some(st)) = ha.read_entity(valve).await
            && st.state.eq_ignore_ascii_case("on")
        {
            warn!(
                room = room_id,
                valve, "Valve still reads ON after close — retrying once"
            );
            let _ = ha.set_switch(valve, false).await;
            tokio::time::sleep(self.valve_settle).await;
            if let Ok(Some(st2)) = ha.read_entity(valve).await
                && st2.state.eq_ignore_ascii_case("on")
            {
                let msg = format!("Valve {valve} failed to close after shot (still reads ON)");
                error!(room = room_id, "{msg}");
                valve_stuck_fault = Some(msg);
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
        async fn send_notification(&self, _: &str, _: &str, _: &str) -> anyhow::Result<()> {
            Ok(())
        }
        async fn list_services(&self) -> anyhow::Result<Vec<String>> {
            Ok(Vec::new())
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
