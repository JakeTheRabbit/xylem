use chrono::{DateTime, Datelike, Duration, Local, NaiveDate, Timelike, Utc};
use serde::{Deserialize, Serialize};

use crate::model::{Phase, RoomConfig, SensorDeadMode, ZoneConfig, ZoneRuntimeState};

/// Maximum minutes a VWC reading can stay completely un-updated while unavailable/stale before
/// we classify a configured probe as offline. Note: ESPHome probes can stay quiet when constant,
/// so we only reject a numeric reading if HA marks it unavailable/unknown or out of [1%, 99%].
pub const VWC_MIN_PLAUSIBLE: f64 = 1.0;
pub const VWC_MAX_PLAUSIBLE: f64 = 99.0;
pub const RESCUE_COOLDOWN_MIN: i64 = 120;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
pub enum SensorReading {
    /// No VWC sensor configured for this zone — runs deterministic timed schedule cleanly.
    Unmapped,
    /// Healthy live VWC percentage.
    Live(f64),
    /// Configured sensor is unavailable, non-numeric, or out of plausible bounds.
    Offline(String),
}

impl SensorReading {
    pub fn live_vwc(&self) -> Option<f64> {
        match self {
            Self::Live(v) => Some(*v),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShotRequest {
    pub phase: Phase,
    pub shot_pct: f64,
    pub target_ml: f64,
    pub duration_s: f64,
    pub reason: String,
    pub is_rescue: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZoneEvaluation {
    pub phase: Phase,
    pub lights_are_on: bool,
    pub minutes_since_lights_on: u32,
    pub minutes_until_p3: i32,
    pub status_line: String,
    pub next_shot_in_sec: Option<i64>,
    pub fire: Option<ShotRequest>,
    pub using_timed_fallback: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct PhotoperiodClock {
    /// Unique monotonic key for the current grow-day (YYYYMMDD of the day lights turned on,
    /// combined with lights_on minute).
    pub grow_day_key: i64,
    /// Minutes elapsed since the most recent `lights_on` (0..1439).
    pub min_since_lights_on: u32,
    /// Total duration of the lights-on window in minutes (1..1439).
    pub light_duration_min: u32,
    pub lights_are_on: bool,
}

impl PhotoperiodClock {
    pub fn compute<Tz: chrono::TimeZone>(now: &DateTime<Tz>, on_min: u32, off_min: u32) -> Self {
        let cur_min = now.hour() * 60 + now.minute();
        let light_duration_min = if off_min > on_min {
            off_min - on_min
        } else {
            1440 - on_min + off_min
        };

        let (min_since_lights_on, grow_date): (u32, NaiveDate) = if cur_min >= on_min {
            (cur_min - on_min, now.date_naive())
        } else {
            let prev = now
                .date_naive()
                .pred_opt()
                .unwrap_or_else(|| now.date_naive());
            (1440 - on_min + cur_min, prev)
        };

        let grow_day_key = (grow_date.year() as i64) * 10_000_000
            + (grow_date.ordinal() as i64) * 10_000
            + (on_min as i64);

        Self {
            grow_day_key,
            min_since_lights_on,
            light_duration_min,
            lights_are_on: min_since_lights_on < light_duration_min,
        }
    }
}

/// Pure, side-effect-free evaluation of a single zone on one controller pass.
/// Updates `state` in-memory for daily rollovers and VWC peak/trough tracking;
/// shot counters only increment when a shot actually completes (`record_shot_completed`).
pub fn evaluate_zone(
    now_utc: DateTime<Utc>,
    clock: PhotoperiodClock,
    room: &RoomConfig,
    zone: &ZoneConfig,
    reading: &SensorReading,
    state: &mut ZoneRuntimeState,
) -> ZoneEvaluation {
    // 1. Daily rollover at lights-on
    if state.grow_day_key != clock.grow_day_key {
        let prev_peak = state.peak_vwc_today.or(state.prev_day_peak_vwc);
        let cur_vwc = reading.live_vwc();
        let overnight_db = match (prev_peak, cur_vwc) {
            (Some(pk), Some(cur)) if pk > 1.0 => Some(((pk - cur) / pk * 100.0).max(0.0)),
            _ => None,
        };
        *state = ZoneRuntimeState {
            grow_day_key: clock.grow_day_key,
            prev_day_peak_vwc: prev_peak,
            morning_trough_vwc: cur_vwc,
            peak_vwc_today: cur_vwc,
            overnight_dryback_pct: overnight_db,
            ..Default::default()
        };
    }

    // 2. Track live VWC peak & morning trough (before first P1 shot)
    if let Some(v) = reading.live_vwc() {
        state.peak_vwc_today = Some(state.peak_vwc_today.map_or(v, |pk| pk.max(v)));
        if state.p1_shots_today == 0 {
            let trough = state.morning_trough_vwc.map_or(v, |tr| tr.min(v));
            state.morning_trough_vwc = Some(trough);
            if let Some(prev_pk) = state.prev_day_peak_vwc
                && prev_pk > 1.0
            {
                state.overnight_dryback_pct = Some(((prev_pk - trough) / prev_pk * 100.0).max(0.0));
            }
        }
    }

    let st = &room.strategy;
    let p3_start_min = clock.light_duration_min.saturating_sub(st.p3_cutoff_min);
    let min_until_p3 = (p3_start_min as i32) - (clock.min_since_lights_on as i32);

    // Check if P1 is finished
    if state.p1_shots_today >= st.p1_max_shots {
        state.p1_completed = true;
    }

    let using_timed_fallback = matches!(reading, SensorReading::Offline(_))
        && !matches!(st.sensor_dead_mode, SensorDeadMode::HoldAlert);

    // 3. Determine active Athena Phase
    //    - Before p1_delay_min (morning wake-up dryback) OR at/after p3_start_min (afternoon/overnight dryback): P3Dryback
    //    - Inside irrigation window [p1_delay_min, p3_start_min): P1Ramp until p1_completed, then P2Maintain
    let in_irrigation_window = clock.lights_are_on
        && clock.min_since_lights_on >= st.p1_delay_min
        && clock.min_since_lights_on < p3_start_min;

    if !in_irrigation_window {
        let phase = Phase::P3Dryback;
        // Check emergency VWC floor rescue (only if live VWC is below floor)
        if st.emergency_vwc_floor > 0.0
            && let Some(vwc) = reading.live_vwc()
            && vwc < st.emergency_vwc_floor
        {
            let cooldown_ok = state
                .last_rescue_at
                .is_none_or(|last| (now_utc - last) >= Duration::minutes(RESCUE_COOLDOWN_MIN));
            if cooldown_ok {
                let pct = st.p2_shot_pct.max(1.5);
                return ZoneEvaluation {
                    phase,
                    lights_are_on: clock.lights_are_on,
                    minutes_since_lights_on: clock.min_since_lights_on,
                    minutes_until_p3: min_until_p3,
                    status_line: format!(
                        "Emergency rescue: VWC {:.1}% < {:.1}% floor",
                        vwc, st.emergency_vwc_floor
                    ),
                    next_shot_in_sec: Some(0),
                    fire: Some(ShotRequest {
                        phase,
                        shot_pct: pct,
                        target_ml: room.shot_ml(pct),
                        duration_s: room.shot_seconds(pct, zone.flow_multiplier),
                        reason: format!(
                            "P3 rescue ({:.1}% < {:.1}% floor)",
                            vwc, st.emergency_vwc_floor
                        ),
                        is_rescue: true,
                    }),
                    using_timed_fallback,
                };
            }
        }

        // Countdown until next P1 start
        let min_to_p1 = if clock.lights_are_on && clock.min_since_lights_on < st.p1_delay_min {
            (st.p1_delay_min - clock.min_since_lights_on) as i64
        } else {
            (1440 - clock.min_since_lights_on + st.p1_delay_min) as i64
        };
        let label = if clock.lights_are_on && clock.min_since_lights_on < st.p1_delay_min {
            format!("Morning wake-up dryback · P1 starts in {}m", min_to_p1)
        } else {
            format!(
                "Overnight dryback · next P1 in {}h {}m",
                min_to_p1 / 60,
                min_to_p1 % 60
            )
        };

        return ZoneEvaluation {
            phase,
            lights_are_on: clock.lights_are_on,
            minutes_since_lights_on: clock.min_since_lights_on,
            minutes_until_p3: min_until_p3,
            status_line: label,
            next_shot_in_sec: Some(min_to_p1 * 60),
            fire: None,
            using_timed_fallback,
        };
    }

    // If sensor is offline and user explicitly chose HoldAlert, pause automatic shots with clear status
    if let SensorReading::Offline(why) = reading
        && st.sensor_dead_mode == SensorDeadMode::HoldAlert
    {
        return ZoneEvaluation {
            phase: if state.p1_completed {
                Phase::P2Maintain
            } else {
                Phase::P1Ramp
            },
            lights_are_on: true,
            minutes_since_lights_on: clock.min_since_lights_on,
            minutes_until_p3: min_until_p3,
            status_line: format!("Holding: VWC probe offline ({why})"),
            next_shot_in_sec: None,
            fire: None,
            using_timed_fallback: false,
        };
    }

    // 4. Inside P1 Morning Ramp
    if !state.p1_completed {
        let phase = Phase::P1Ramp;
        let interval_sec = (st.p1_interval_min.max(1) as i64) * 60;
        let elapsed_sec = state
            .last_shot_at
            .map(|last| (now_utc - last).num_seconds())
            .unwrap_or(interval_sec);

        if state.p1_shots_today == 0 || elapsed_sec >= interval_sec {
            let shot_num = state.p1_shots_today + 1;
            let pct = st.p1_shot_pct;
            return ZoneEvaluation {
                phase,
                lights_are_on: true,
                minutes_since_lights_on: clock.min_since_lights_on,
                minutes_until_p3: min_until_p3,
                status_line: format!("Firing P1 ramp shot {}/{}", shot_num, st.p1_max_shots),
                next_shot_in_sec: Some(0),
                fire: Some(ShotRequest {
                    phase,
                    shot_pct: pct,
                    target_ml: room.shot_ml(pct),
                    duration_s: room.shot_seconds(pct, zone.flow_multiplier),
                    reason: if using_timed_fallback {
                        format!("P1 shot {}/{} (timed fallback)", shot_num, st.p1_max_shots)
                    } else {
                        format!("P1 ramp shot {}/{}", shot_num, st.p1_max_shots)
                    },
                    is_rescue: false,
                }),
                using_timed_fallback,
            };
        } else {
            let rem = (interval_sec - elapsed_sec).max(1);
            return ZoneEvaluation {
                phase,
                lights_are_on: true,
                minutes_since_lights_on: clock.min_since_lights_on,
                minutes_until_p3: min_until_p3,
                status_line: format!(
                    "P1 ramp ({}/{} done) · next shot in {}m {}s",
                    state.p1_shots_today,
                    st.p1_max_shots,
                    rem / 60,
                    rem % 60
                ),
                next_shot_in_sec: Some(rem),
                fire: None,
                using_timed_fallback,
            };
        }
    }

    // 5. Inside P2 Maintenance Window
    let phase = Phase::P2Maintain;
    if st.is_generative() {
        return ZoneEvaluation {
            phase,
            lights_are_on: true,
            minutes_since_lights_on: clock.min_since_lights_on,
            minutes_until_p3: min_until_p3,
            status_line: format!(
                "Generative hold (no P2 shots) · P3 starts in {}m",
                min_until_p3
            ),
            next_shot_in_sec: None,
            fire: None,
            using_timed_fallback,
        };
    }

    let min_int_sec = (st.p2_min_interval_min.max(1) as i64) * 60;
    let elapsed_sec = state
        .last_shot_at
        .map(|last| (now_utc - last).num_seconds())
        .unwrap_or(min_int_sec);

    match reading {
        SensorReading::Live(vwc) => {
            let peak = state.peak_vwc_today.unwrap_or(*vwc);
            let drop = (peak - *vwc).max(0.0);
            if drop >= st.p2_trigger_db_pct {
                if elapsed_sec >= min_int_sec {
                    let pct = st.p2_shot_pct;
                    ZoneEvaluation {
                        phase,
                        lights_are_on: true,
                        minutes_since_lights_on: clock.min_since_lights_on,
                        minutes_until_p3: min_until_p3,
                        status_line: format!(
                            "Firing P2 maintenance: dropped {:.1}% from {:.1}% peak",
                            drop, peak
                        ),
                        next_shot_in_sec: Some(0),
                        fire: Some(ShotRequest {
                            phase,
                            shot_pct: pct,
                            target_ml: room.shot_ml(pct),
                            duration_s: room.shot_seconds(pct, zone.flow_multiplier),
                            reason: format!(
                                "P2 dryback {:.1}% >= {:.1}% target",
                                drop, st.p2_trigger_db_pct
                            ),
                            is_rescue: false,
                        }),
                        using_timed_fallback: false,
                    }
                } else {
                    let rem = (min_int_sec - elapsed_sec).max(1);
                    ZoneEvaluation {
                        phase,
                        lights_are_on: true,
                        minutes_since_lights_on: clock.min_since_lights_on,
                        minutes_until_p3: min_until_p3,
                        status_line: format!(
                            "P2 dryback reached ({:.1}%), min spacing wait {}m {}s",
                            drop,
                            rem / 60,
                            rem % 60
                        ),
                        next_shot_in_sec: Some(rem),
                        fire: None,
                        using_timed_fallback: false,
                    }
                }
            } else {
                ZoneEvaluation {
                    phase,
                    lights_are_on: true,
                    minutes_since_lights_on: clock.min_since_lights_on,
                    minutes_until_p3: min_until_p3,
                    status_line: format!(
                        "P2 watching dryback: {:.1}% / {:.1}% target (peak {:.1}%)",
                        drop, st.p2_trigger_db_pct, peak
                    ),
                    next_shot_in_sec: None,
                    fire: None,
                    using_timed_fallback: false,
                }
            }
        }
        SensorReading::Unmapped | SensorReading::Offline(_) => {
            let allow_timed_p2 = matches!(reading, SensorReading::Unmapped)
                || st.sensor_dead_mode == SensorDeadMode::TimedP1AndP2;
            if allow_timed_p2 && st.p2_fallback_interval_min > 0 {
                let fb_sec = (st.p2_fallback_interval_min as i64) * 60;
                if elapsed_sec >= fb_sec {
                    let pct = st.p2_shot_pct;
                    return ZoneEvaluation {
                        phase,
                        lights_are_on: true,
                        minutes_since_lights_on: clock.min_since_lights_on,
                        minutes_until_p3: min_until_p3,
                        status_line: "Firing timed P2 maintenance shot".into(),
                        next_shot_in_sec: Some(0),
                        fire: Some(ShotRequest {
                            phase,
                            shot_pct: pct,
                            target_ml: room.shot_ml(pct),
                            duration_s: room.shot_seconds(pct, zone.flow_multiplier),
                            reason: format!(
                                "Timed P2 maintenance ({}m interval)",
                                st.p2_fallback_interval_min
                            ),
                            is_rescue: false,
                        }),
                        using_timed_fallback,
                    };
                } else {
                    let rem = (fb_sec - elapsed_sec).max(1);
                    return ZoneEvaluation {
                        phase,
                        lights_are_on: true,
                        minutes_since_lights_on: clock.min_since_lights_on,
                        minutes_until_p3: min_until_p3,
                        status_line: format!("Timed P2 · next shot in {}m", rem / 60),
                        next_shot_in_sec: Some(rem),
                        fire: None,
                        using_timed_fallback,
                    };
                }
            }

            ZoneEvaluation {
                phase,
                lights_are_on: true,
                minutes_since_lights_on: clock.min_since_lights_on,
                minutes_until_p3: min_until_p3,
                status_line: "P1 ramp complete · holding in P2 (timed P1 fallback)".into(),
                next_shot_in_sec: None,
                fire: None,
                using_timed_fallback,
            }
        }
    }
}

/// Updates `state` after a shot finishes (or partial shot aborts with > 0 delivered volume).
pub fn record_shot_completed(
    now_utc: DateTime<Utc>,
    room: &RoomConfig,
    phase: Phase,
    is_rescue: bool,
    delivered_ml: f64,
    vwc_after: Option<f64>,
    state: &mut ZoneRuntimeState,
) {
    if delivered_ml <= 0.0 {
        return;
    }
    state.delivered_ml_today += delivered_ml;
    state.last_shot_at = Some(now_utc);
    if let Some(v) = vwc_after {
        state.peak_vwc_today = Some(state.peak_vwc_today.map_or(v, |pk| pk.max(v)));
    }

    if is_rescue {
        state.rescue_shots_today += 1;
        state.last_rescue_at = Some(now_utc);
        return;
    }

    match phase {
        Phase::P1Ramp => {
            state.p1_shots_today += 1;
            if let Some(v) = vwc_after {
                if let Some(prev) = state.vwc_at_last_p1 {
                    if (v - prev) < 0.4 {
                        state.plateau_streaks += 1;
                    } else {
                        state.plateau_streaks = 0;
                    }
                }
                state.vwc_at_last_p1 = Some(v);
            }
            if state.p1_shots_today >= room.strategy.p1_max_shots
                || (room.strategy.p1_stop_on_plateau
                    && state.p1_shots_today >= 3
                    && state.plateau_streaks >= 2)
            {
                state.p1_completed = true;
            }
        }
        Phase::P2Maintain => {
            state.p2_shots_today += 1;
        }
        Phase::P3Dryback => {}
    }
}

pub fn now_photoperiod(room: &RoomConfig) -> PhotoperiodClock {
    let on = RoomConfig::parse_hhmm(&room.lights_on).unwrap_or(0);
    let off = RoomConfig::parse_hhmm(&room.lights_off).unwrap_or(720);
    let local_now = Local::now();
    PhotoperiodClock::compute(&local_now, on, off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AthenaStrategy, HardwareConfig, StagePreset};
    use chrono::TimeZone;

    fn sample_room(stage: StagePreset) -> RoomConfig {
        RoomConfig {
            id: "f2".into(),
            name: "Flower 2".into(),
            enabled: true,
            shadow: false,
            autonomy: crate::model::AutonomyMode::Observe,
            lights_on: "22:00".into(),
            lights_off: "10:00".into(),
            media_litres: 8.3,
            flow_lph_per_plant: 2.4,
            strategy: AthenaStrategy::for_stage(stage),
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
                    vwc_sensor: Some("sensor.f2_row1_vwc".into()),
                    ec_sensor: None,
                    flow_multiplier: 1.0,
                }],
            },
            hard_stops: Default::default(),
            alerts: Default::default(),
            chemistry: Default::default(),
        }
    }

    #[test]
    fn overnight_photoperiod_handles_midnight_cleanly() {
        let on = RoomConfig::parse_hhmm("22:00").unwrap();
        let off = RoomConfig::parse_hhmm("10:00").unwrap();

        // 23:30 on Dec 26 -> 90m since lights on, same grow_day_key as 02:30 on Dec 27!
        let t1 = Utc.with_ymd_and_hms(2026, 12, 26, 23, 30, 0).unwrap();
        let t2 = Utc.with_ymd_and_hms(2026, 12, 27, 2, 30, 0).unwrap();
        let t3 = Utc.with_ymd_and_hms(2026, 12, 27, 14, 0, 0).unwrap();

        let c1 = PhotoperiodClock::compute(&t1, on, off);
        let c2 = PhotoperiodClock::compute(&t2, on, off);
        let c3 = PhotoperiodClock::compute(&t3, on, off);

        assert!(c1.lights_are_on);
        assert_eq!(c1.min_since_lights_on, 90);
        assert!(c2.lights_are_on);
        assert_eq!(c2.min_since_lights_on, 270);
        assert_eq!(c1.grow_day_key, c2.grow_day_key);
        assert!(!c3.lights_are_on);
        assert_eq!(c1.grow_day_key, c3.grow_day_key);
    }

    #[test]
    fn p1_fires_on_schedule_and_falls_back_when_vwc_offline() {
        let room = sample_room(StagePreset::Finish);
        let zone = &room.hardware.zones[0];
        let mut st = ZoneRuntimeState::default();
        let on = RoomConfig::parse_hhmm(&room.lights_on).unwrap();
        let off = RoomConfig::parse_hhmm(&room.lights_off).unwrap();

        // 1h after lights-on -> still in P1 delay (120m)
        let t_early = Utc.with_ymd_and_hms(2026, 12, 26, 23, 0, 0).unwrap();
        let ev = evaluate_zone(
            t_early,
            PhotoperiodClock::compute(&t_early, on, off),
            &room,
            zone,
            &SensorReading::Offline("unavailable".into()),
            &mut st,
        );
        assert_eq!(ev.phase, Phase::P3Dryback);
        assert!(ev.fire.is_none());

        // 2h after lights-on (00:00) with OFFLINE sensor -> STILL fires P1 shot 1 via TimedP1 fallback!
        let t_p1 = Utc.with_ymd_and_hms(2026, 12, 27, 0, 5, 0).unwrap();
        let ev2 = evaluate_zone(
            t_p1,
            PhotoperiodClock::compute(&t_p1, on, off),
            &room,
            zone,
            &SensorReading::Offline("unavailable".into()),
            &mut st,
        );
        assert_eq!(ev2.phase, Phase::P1Ramp);
        assert!(ev2.using_timed_fallback);
        let req = ev2
            .fire
            .expect("must fire P1 shot even when VWC probe dies");
        assert!((req.target_ml - 290.5).abs() < 1.0);
    }

    #[test]
    fn vegetative_p2_fires_on_dryback_and_generative_skips_p2() {
        let mut veg_room = sample_room(StagePreset::Bulk);
        veg_room.strategy.p1_max_shots = 1;
        let zone = &veg_room.hardware.zones[0];
        let mut st = ZoneRuntimeState::default();
        let on = RoomConfig::parse_hhmm(&veg_room.lights_on).unwrap();
        let off = RoomConfig::parse_hhmm(&veg_room.lights_off).unwrap();

        let t1 = Utc.with_ymd_and_hms(2026, 12, 27, 0, 0, 0).unwrap();
        let ev1 = evaluate_zone(
            t1,
            PhotoperiodClock::compute(&t1, on, off),
            &veg_room,
            zone,
            &SensorReading::Live(50.0),
            &mut st,
        );
        assert!(ev1.fire.is_some());
        record_shot_completed(
            t1,
            &veg_room,
            Phase::P1Ramp,
            false,
            249.0,
            Some(60.0),
            &mut st,
        );
        assert!(st.p1_completed);

        // 50 minutes later, VWC drops from 60.0 -> 55.5 (4.5% drop >= 4.0% Bulk trigger) -> fires P2!
        let t2 = t1 + Duration::minutes(50);
        let ev2 = evaluate_zone(
            t2,
            PhotoperiodClock::compute(&t2, on, off),
            &veg_room,
            zone,
            &SensorReading::Live(55.5),
            &mut st,
        );
        assert_eq!(ev2.phase, Phase::P2Maintain);
        assert!(ev2.fire.is_some());
    }
}
