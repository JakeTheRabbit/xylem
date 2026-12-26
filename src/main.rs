mod actuator;
mod brain;
mod chemistry;
mod engine;
mod ha;
mod model;
mod safety;
mod server;
mod store;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, Subcommand};
use serde_json::json;
use tokio::sync::{Mutex, RwLock, broadcast};
use tracing::{info, warn};

use crate::actuator::Actuator;
use crate::brain::BrainEngine;
use crate::chemistry::ChemistryEngine;
use crate::ha::{DemoHaClient, HaBackend, LiveHaClient};
use crate::model::{
    AlertsOnlyConfig, AthenaStrategy, AutonomyMode, BandAlertConfig, BrainToolCallLog,
    FloatSwitchConfig, HardStopsConfig, HardwareConfig, PeriPumpConfig, PumpRole, RoomConfig,
    RoomRuntimeState, StagePreset, SumpAlertConfig, TankChemistryConfig, ZoneConfig,
};
use crate::safety::SafetyMonitor;
use crate::server::{AppState, ManagedRoom, build_router};
use crate::store::Store;

#[derive(Parser, Debug)]
#[command(
    name = "xylem",
    version,
    about = "First-principles P1/P2/P3 crop steering controller with Frontier Brain"
)]
struct Cli {
    #[arg(long, env = "XYLEM_HOST", default_value = "0.0.0.0")]
    host: String,

    #[arg(long, env = "XYLEM_PORT", default_value_t = 8422)]
    port: u16,

    #[arg(long, env = "XYLEM_DB", default_value = "./xylem.db")]
    db: PathBuf,

    /// Global shadow mode: logs and charts decisions, sends ZERO switch/notify calls to Home Assistant.
    #[arg(long, env = "XYLEM_SHADOW", default_value_t = false)]
    shadow: bool,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Exits 0 if the running Xylem server responds healthy on /api/health.
    Healthcheck,
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    if matches!(cli.command, Some(Commands::Healthcheck)) {
        let url = format!("http://127.0.0.1:{}/api/health", cli.port);
        let resp = reqwest::get(&url).await?;
        if resp.status().is_success() {
            return Ok(());
        }
        anyhow::bail!("Healthcheck failed with status {}", resp.status());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "xylem=info".into()),
        )
        .init();

    let store = Arc::new(Store::open(&cli.db)?);

    let (ha, is_demo): (Arc<dyn HaBackend>, bool) = match LiveHaClient::from_env()? {
        Some(live) => {
            info!(mode = live.mode_label(), "Connected to Home Assistant");
            (Arc::new(live), false)
        }
        None => {
            info!("No SUPERVISOR_TOKEN or XYLEM_HA_URL set — starting in Demo Simulator mode");
            (Arc::new(DemoHaClient::new_seeded()), true)
        }
    };

    if cli.shadow {
        info!(
            "GLOBAL SHADOW MODE ACTIVE: no Home Assistant switches or push scripts will be called"
        );
    }

    let mut loaded = store.load_rooms()?;
    if loaded.is_empty() && is_demo {
        let demo_room = seed_demo_room();
        let mut demo_rt = RoomRuntimeState::default();
        for zid in [1_u32, 2, 3] {
            demo_rt.zones.insert(
                zid,
                crate::model::ZoneRuntimeState {
                    grow_day_key: 0,
                    p1_shots_today: 4,
                    p2_shots_today: 1,
                    rescue_shots_today: 0,
                    delivered_ml_today: 1162.0,
                    p1_completed: false,
                    plateau_streaks: 0,
                    vwc_at_last_p1: Some(54.2),
                    peak_vwc_today: Some(58.6),
                    prev_day_peak_vwc: Some(60.4),
                    morning_trough_vwc: Some(46.8),
                    overnight_dryback_pct: Some(22.5),
                    last_shot_at: Some(chrono::Utc::now() - chrono::Duration::minutes(12)),
                    last_rescue_at: None,
                },
            );
        }
        store.save_room(&demo_room, &demo_rt)?;
        let _ = store.record_event(
            "f2",
            "brain",
            "EMPTY_BLOOM_CAUGHT",
            "Spotted Core +0.78 EC / Bloom +0.01 EC in batch history — refused Core top-up, kept watering, alerted grower",
        );
        let _ = store.record_brain_run(
            Some("f2"),
            "alert:FEED_EC",
            "observe (shadow)",
            "Low batch EC (0.96 vs 2.4–3.2 target) is caused by an **empty or air-locked Athena Bloom jug**, NOT under-dosing across the board. HA Recorder history shows Core raised EC from 0.18 → 0.96 (+0.78 mS/cm) while Bloom fired 20 min later and moved EC 0.96 → 0.97 (+0.01 mS/cm). **Do NOT dose Core** (risks Ca/N toxicity). Watering continues normally so plants never starve. Replace/prime the Bloom jug, then dose only the missing Bloom portion with recirc confirmed >= 80 W.",
            &[
                BrainToolCallLog {
                    tool: "get_room_dossier".into(),
                    input: json!({ "room_id": "f2" }),
                    output: json!({ "ok": true, "stage": "bulk", "feed_ec": 2.8, "tank_pct": 84 }),
                    executed: true,
                },
                BrainToolCallLog {
                    tool: "get_ha_history".into(),
                    input: json!({
                        "entity_ids": [
                            "sensor.f2_feed_ec",
                            "button.f2_peri_core_start",
                            "button.f2_peri_bloom_start"
                        ],
                        "hours": 6
                    }),
                    output: json!({
                        "ok": true,
                        "ec_delta_after_core": "+0.78 mS/cm",
                        "ec_delta_after_bloom": "+0.01 mS/cm"
                    }),
                    executed: true,
                },
                BrainToolCallLog {
                    tool: "notify_grower".into(),
                    input: json!({
                        "room_id": "f2",
                        "title": "F2 Bloom jug likely empty",
                        "message": "Core raised EC +0.78, Bloom added +0.01. Refusing Core top-up; swap/prime Bloom."
                    }),
                    output: json!({ "executed": false, "status": "proposed" }),
                    executed: false,
                },
            ],
        );
        let now = chrono::Utc::now();
        for (i, (zid, zname, reason, v_b, v_a)) in [
            (1_u32, "Row 1", "P1 ramp shot 3/7", 49.8, 54.2),
            (2_u32, "Row 2", "P1 ramp shot 3/7", 48.1, 51.8),
            (3_u32, "Row 3", "P1 ramp shot 3/7", 46.2, 49.6),
        ]
        .into_iter()
        .enumerate()
        {
            let _ = store.record_shot(
                "f2",
                zid,
                zname,
                "P1 Ramp",
                reason,
                now - chrono::Duration::minutes((25 - i * 6) as i64),
                374.0,
                374.0,
                249.0,
                Some(v_b),
                Some(v_a),
                "ok",
            );
        }
        loaded.push((demo_room, demo_rt));
    }

    let mut rooms_map = BTreeMap::new();
    for (cfg, rt) in loaded {
        rooms_map.insert(
            cfg.id.clone(),
            ManagedRoom {
                config: cfg,
                runtime: rt,
                last_evals: BTreeMap::new(),
                last_hard_stop: None,
                last_alerts: Vec::new(),
            },
        );
    }

    let (tx, _) = broadcast::channel(64);
    let app_state = Arc::new(AppState {
        global_shadow: cli.shadow,
        store,
        ha,
        actuator: Arc::new(Actuator::new()),
        chemistry: Arc::new(ChemistryEngine::new()),
        brain: Arc::new(BrainEngine::new()),
        safety: Mutex::new(SafetyMonitor::default()),
        rooms: RwLock::new(rooms_map),
        ha_states: RwLock::new(Default::default()),
        tx,
    });

    app_state.tick_once(true).await;

    // Background 5-second deterministic Spinal Cord loop
    let loop_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut tick_count: u64 = 0;
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.tick().await;
        loop {
            interval.tick().await;
            tick_count += 1;
            let sample = tick_count.is_multiple_of(12);
            loop_state.tick_once(sample).await;
            if tick_count.is_multiple_of(720) {
                let _ = loop_state.store.prune_old_samples();
            }
        }
    });

    let addr: SocketAddr = format!("{}:{}", cli.host, cli.port).parse()?;
    info!("Xylem dashboard & API listening at http://{addr}");
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let router = build_router(Arc::clone(&app_state));

    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal(Arc::clone(&app_state)))
        .await?;

    Ok(())
}

async fn shutdown_signal(state: Arc<AppState>) {
    let _ = tokio::signal::ctrl_c().await;
    warn!("Shutdown requested — cancelling active shots and ensuring all pumps/valves are closed");
    let rooms: Vec<RoomConfig> = state
        .rooms
        .read()
        .await
        .values()
        .map(|m| m.config.clone())
        .collect();
    for r in &rooms {
        state.actuator.cancel_room(&r.id).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    if !state.global_shadow {
        for r in &rooms {
            if !r.shadow {
                let _ = state.ha.set_switch(&r.hardware.pump, false).await;
                if let Some(ml) = r.hardware.mainline.as_deref() {
                    let _ = state.ha.set_switch(ml, false).await;
                }
                for z in &r.hardware.zones {
                    let _ = state.ha.set_switch(&z.valve, false).await;
                }
            }
        }
    }
}

pub fn seed_demo_room() -> RoomConfig {
    RoomConfig {
        id: "f2".into(),
        name: "Flower 2".into(),
        enabled: true,
        shadow: true,
        autonomy: AutonomyMode::Observe,
        lights_on: "22:00".into(),
        lights_off: "10:00".into(),
        media_litres: 8.3,
        flow_lph_per_plant: 2.4,
        strategy: AthenaStrategy::for_stage(StagePreset::Bulk),
        hardware: HardwareConfig {
            pump: "switch.f2_main_pump".into(),
            mainline: Some("switch.f2_mainline".into()),
            max_shot_sec: 900,
            pump_power_sensor: Some("sensor.f2_pump_power".into()),
            backup_pump: None,
            sensor_node_restarts: vec![],
            zones: vec![
                ZoneConfig {
                    id: 1,
                    name: "Row 1".into(),
                    valve: "switch.f2_row1".into(),
                    vwc_sensor: Some("sensor.f2_row1_vwc".into()),
                    ec_sensor: Some("sensor.f2_row1_ec".into()),
                    flow_multiplier: 1.0,
                },
                ZoneConfig {
                    id: 2,
                    name: "Row 2".into(),
                    valve: "switch.f2_row2".into(),
                    vwc_sensor: Some("sensor.f2_row2_vwc".into()),
                    ec_sensor: Some("sensor.f2_row2_ec".into()),
                    flow_multiplier: 1.0,
                },
                ZoneConfig {
                    id: 3,
                    name: "Row 3".into(),
                    valve: "switch.f2_row3".into(),
                    vwc_sensor: Some("sensor.f2_row3_vwc".into()),
                    ec_sensor: Some("sensor.f2_row3_ec".into()),
                    flow_multiplier: 1.0,
                },
            ],
        },
        hard_stops: HardStopsConfig {
            low_float: Some(FloatSwitchConfig {
                entity: "binary_sensor.f2_tank_low_float".into(),
                trip_state: "off".into(),
            }),
            leak_sensors: vec!["binary_sensor.f2_floor_leak".into()],
            hold_switches: vec!["input_boolean.f2_dosing_hold".into()],
        },
        alerts: AlertsOnlyConfig {
            feed_ec: Some(BandAlertConfig {
                entity: "sensor.f2_feed_ec".into(),
                min: 2.0,
                max: 3.5,
            }),
            backup_feed_ec: None,
            feed_ph: Some(BandAlertConfig {
                entity: "sensor.f2_feed_ph".into(),
                min: 5.6,
                max: 6.5,
            }),
            backup_feed_ph: Some("sensor.f2_feed_ph".into()),
            tank_level_sensor: Some("sensor.f2_tank_level".into()),
            sump_power: Some(SumpAlertConfig {
                entity: "sensor.f2_sump_power".into(),
                threshold_w: 20.0,
                stuck_min: 30,
            }),
            notify_service: Some("script/crop_steering_push".into()),
        },
        chemistry: TankChemistryConfig {
            tank_size_l: 200.0,
            mix_pump: Some("switch.f2_main_pump".into()),
            mix_valve: Some("switch.f2_recirc_valve".into()),
            mix_power_sensor: Some("sensor.f2_pump_power".into()),
            mix_min_watts: 80.0,
            mix_minutes: 4,
            target_ph_min: 5.8,
            target_ph_max: 6.2,
            max_ph_dose_ml: 35.0,
            max_macro_dose_ml: 500.0,
            target_ec_min: 2.4,
            target_ec_max: 3.2,
            refill_action: Some("script.f2_auto_refill".into()),
            fill_valve: Some("switch.f2_ro_fill_valve".into()),
            full_sensor: None,
            full_state: "on".into(),
            pumps: vec![
                PeriPumpConfig {
                    id: "balance".into(),
                    name: "Athena Balance (pH Up)".into(),
                    role: PumpRole::BalancePhUp,
                    volume_entity: Some("number.f2_peri_balance_ml".into()),
                    start_entity: "button.f2_peri_balance_start".into(),
                    power_entity: None,
                    flow_ml_min: 120.0,
                    batch_ml: 300.0,
                    stock_capacity_ml: 50_000.0,
                    stock_remaining_ml: 38_400.0,
                },
                PeriPumpConfig {
                    id: "ph_down".into(),
                    name: "pH Down (Acid)".into(),
                    role: PumpRole::PhDown,
                    volume_entity: Some("number.f2_peri_ph_down_ml".into()),
                    start_entity: "button.f2_peri_ph_down_start".into(),
                    power_entity: None,
                    flow_ml_min: 90.0,
                    batch_ml: 0.0,
                    stock_capacity_ml: 10_000.0,
                    stock_remaining_ml: 8_200.0,
                },
                PeriPumpConfig {
                    id: "core".into(),
                    name: "Athena Core".into(),
                    role: PumpRole::Core,
                    volume_entity: Some("number.f2_peri_core_ml".into()),
                    start_entity: "button.f2_peri_core_start".into(),
                    power_entity: None,
                    flow_ml_min: 150.0,
                    batch_ml: 1080.0,
                    stock_capacity_ml: 50_000.0,
                    stock_remaining_ml: 29_500.0,
                },
                PeriPumpConfig {
                    id: "bloom".into(),
                    name: "Athena Bloom".into(),
                    role: PumpRole::Bloom,
                    volume_entity: Some("number.f2_peri_bloom_ml".into()),
                    start_entity: "button.f2_peri_bloom_start".into(),
                    power_entity: None,
                    flow_ml_min: 150.0,
                    batch_ml: 1800.0,
                    stock_capacity_ml: 50_000.0,
                    stock_remaining_ml: 33_100.0,
                },
                PeriPumpConfig {
                    id: "cleanse".into(),
                    name: "Athena Cleanse".into(),
                    role: PumpRole::Cleanse,
                    volume_entity: Some("number.f2_peri_cleanse_ml".into()),
                    start_entity: "button.f2_peri_cleanse_start".into(),
                    power_entity: None,
                    flow_ml_min: 110.0,
                    batch_ml: 200.0,
                    stock_capacity_ml: 50_000.0,
                    stock_remaining_ml: 42_000.0,
                },
            ],
        },
    }
}
