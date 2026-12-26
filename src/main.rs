mod actuator;
mod engine;
mod ha;
mod healer;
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
use tokio::sync::{Mutex, RwLock, broadcast};
use tracing::{info, warn};

use crate::actuator::Actuator;
use crate::ha::{DemoHaClient, HaBackend, LiveHaClient};
use crate::healer::SelfHealer;
use crate::model::{
    AlertsOnlyConfig, AthenaStrategy, BandAlertConfig, FloatSwitchConfig, HardStopsConfig,
    HardwareConfig, RoomConfig, RoomRuntimeState, SelfHealConfig, StagePreset, SumpAlertConfig,
    ZoneConfig,
};
use crate::safety::SafetyMonitor;
use crate::server::{AppState, ManagedRoom, build_router};
use crate::store::Store;

#[derive(Parser, Debug)]
#[command(
    name = "xylem",
    version,
    about = "First-principles P1/P2/P3 crop steering controller"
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
        let demo_rt = RoomRuntimeState::default();
        store.save_room(&demo_room, &demo_rt)?;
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
                last_remedy: None,
            },
        );
    }

    let (tx, _) = broadcast::channel(64);
    let app_state = Arc::new(AppState {
        global_shadow: cli.shadow,
        store,
        ha,
        actuator: Arc::new(Actuator::new()),
        safety: Mutex::new(SafetyMonitor::default()),
        healer: Mutex::new(SelfHealer::default()),
        rooms: RwLock::new(rooms_map),
        ha_states: RwLock::new(Default::default()),
        tx,
    });

    // Initial tick before serving
    app_state.tick_once(true).await;

    // Background 5-second deterministic control loop
    let loop_state = Arc::clone(&app_state);
    tokio::spawn(async move {
        let mut tick_count: u64 = 0;
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.tick().await;
        loop {
            interval.tick().await;
            tick_count += 1;
            // Record VWC/EC history sample once per minute (every 12th 5s tick)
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

fn seed_demo_room() -> RoomConfig {
    RoomConfig {
        id: "f2".into(),
        name: "Flower 2".into(),
        enabled: true,
        shadow: true,
        lights_on: "22:00".into(),
        lights_off: "10:00".into(),
        media_litres: 8.3,
        flow_lph_per_plant: 2.4,
        strategy: AthenaStrategy::for_stage(StagePreset::Bulk),
        hardware: HardwareConfig {
            pump: "switch.f2_main_pump".into(),
            mainline: Some("switch.f2_mainline".into()),
            max_shot_sec: 900,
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
            feed_ph: Some(BandAlertConfig {
                entity: "sensor.f2_feed_ph".into(),
                min: 5.6,
                max: 6.5,
            }),
            tank_level_sensor: Some("sensor.f2_tank_level".into()),
            sump_power: Some(SumpAlertConfig {
                entity: "sensor.f2_sump_power".into(),
                threshold_w: 20.0,
                stuck_min: 30,
            }),
            notify_service: Some("script/crop_steering_push".into()),
        },
        self_heal: SelfHealConfig {
            enabled: true,
            refill_action: Some("script.f2_auto_refill".into()),
            ..Default::default()
        },
    }
}
