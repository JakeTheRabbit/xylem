use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::model::{RoomConfig, RoomRuntimeState};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShotRecord {
    pub id: i64,
    pub room_id: String,
    pub zone_id: u32,
    pub zone_name: String,
    pub phase: String,
    pub reason: String,
    pub started_at: String,
    pub duration_s: f64,
    pub target_s: f64,
    pub delivered_ml: f64,
    pub vwc_before: Option<f64>,
    pub vwc_after: Option<f64>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventRecord {
    pub id: i64,
    pub room_id: String,
    pub severity: String,
    pub code: String,
    pub message: String,
    pub created_at: String,
    pub acked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SamplePoint {
    pub zone_id: u32,
    pub ts: i64,
    pub vwc: Option<f64>,
    pub ec: Option<f64>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).ok();
        }
        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("opening SQLite DB at {:?}", path.as_ref()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA busy_timeout = 5000;

             CREATE TABLE IF NOT EXISTS rooms (
                 id TEXT PRIMARY KEY,
                 config_json TEXT NOT NULL,
                 runtime_json TEXT NOT NULL,
                 updated_at TEXT NOT NULL
             );

             CREATE TABLE IF NOT EXISTS shots (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 room_id TEXT NOT NULL,
                 zone_id INTEGER NOT NULL,
                 zone_name TEXT NOT NULL,
                 phase TEXT NOT NULL,
                 reason TEXT NOT NULL,
                 started_at TEXT NOT NULL,
                 duration_s REAL NOT NULL,
                 target_s REAL NOT NULL,
                 delivered_ml REAL NOT NULL,
                 vwc_before REAL,
                 vwc_after REAL,
                 status TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_shots_room_time ON shots(room_id, started_at DESC);

             CREATE TABLE IF NOT EXISTS events (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 room_id TEXT NOT NULL,
                 severity TEXT NOT NULL,
                 code TEXT NOT NULL,
                 message TEXT NOT NULL,
                 created_at TEXT NOT NULL,
                 acked INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_events_room_time ON events(room_id, id DESC);

             CREATE TABLE IF NOT EXISTS samples (
                 room_id TEXT NOT NULL,
                 zone_id INTEGER NOT NULL,
                 ts INTEGER NOT NULL,
                 vwc REAL,
                 ec REAL
             );
             CREATE INDEX IF NOT EXISTS idx_samples_room_ts ON samples(room_id, ts);",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn load_rooms(&self) -> Result<Vec<(RoomConfig, RoomRuntimeState)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT config_json, runtime_json FROM rooms ORDER BY id ASC")?;
        let rows = stmt.query_map([], |row| {
            let cfg_s: String = row.get(0)?;
            let rt_s: String = row.get(1)?;
            Ok((cfg_s, rt_s))
        })?;
        let mut out = Vec::new();
        for r in rows {
            let (cfg_s, rt_s) = r?;
            if let Ok(cfg) = serde_json::from_str::<RoomConfig>(&cfg_s) {
                let rt = serde_json::from_str::<RoomRuntimeState>(&rt_s).unwrap_or_default();
                out.push((cfg, rt));
            }
        }
        Ok(out)
    }

    pub fn save_room(&self, cfg: &RoomConfig, rt: &RoomRuntimeState) -> Result<()> {
        let cfg_s = serde_json::to_string_pretty(cfg)?;
        let rt_s = serde_json::to_string(rt)?;
        let now = Utc::now().to_rfc3339();
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO rooms (id, config_json, runtime_json, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET
                 config_json = excluded.config_json,
                 runtime_json = excluded.runtime_json,
                 updated_at = excluded.updated_at",
            params![cfg.id, cfg_s, rt_s, now],
        )?;
        Ok(())
    }

    pub fn save_runtime(&self, room_id: &str, rt: &RoomRuntimeState) -> Result<()> {
        let rt_s = serde_json::to_string(rt)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE rooms SET runtime_json = ?1 WHERE id = ?2",
            params![rt_s, room_id],
        )?;
        Ok(())
    }

    pub fn delete_room(&self, room_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM rooms WHERE id = ?1", params![room_id])?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_shot(
        &self,
        room_id: &str,
        zone_id: u32,
        zone_name: &str,
        phase: &str,
        reason: &str,
        started_at: DateTime<Utc>,
        duration_s: f64,
        target_s: f64,
        delivered_ml: f64,
        vwc_before: Option<f64>,
        vwc_after: Option<f64>,
        status: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO shots
             (room_id, zone_id, zone_name, phase, reason, started_at, duration_s, target_s, delivered_ml, vwc_before, vwc_after, status)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                room_id,
                zone_id,
                zone_name,
                phase,
                reason,
                started_at.to_rfc3339(),
                duration_s,
                target_s,
                delivered_ml,
                vwc_before,
                vwc_after,
                status
            ],
        )?;
        Ok(())
    }

    pub fn recent_shots(&self, room_id: &str, limit: usize) -> Result<Vec<ShotRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, room_id, zone_id, zone_name, phase, reason, started_at, duration_s, target_s, delivered_ml, vwc_before, vwc_after, status
             FROM shots WHERE room_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![room_id, limit as i64], |r| {
            Ok(ShotRecord {
                id: r.get(0)?,
                room_id: r.get(1)?,
                zone_id: r.get(2)?,
                zone_name: r.get(3)?,
                phase: r.get(4)?,
                reason: r.get(5)?,
                started_at: r.get(6)?,
                duration_s: r.get(7)?,
                target_s: r.get(8)?,
                delivered_ml: r.get(9)?,
                vwc_before: r.get(10)?,
                vwc_after: r.get(11)?,
                status: r.get(12)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn record_event(
        &self,
        room_id: &str,
        severity: &str,
        code: &str,
        message: &str,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO events (room_id, severity, code, message, created_at, acked)
             VALUES (?1, ?2, ?3, ?4, ?5, 0)",
            params![room_id, severity, code, message, Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn recent_events(&self, room_id: &str, limit: usize) -> Result<Vec<EventRecord>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, room_id, severity, code, message, created_at, acked
             FROM events WHERE room_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![room_id, limit as i64], |r| {
            let ack: i64 = r.get(6)?;
            Ok(EventRecord {
                id: r.get(0)?,
                room_id: r.get(1)?,
                severity: r.get(2)?,
                code: r.get(3)?,
                message: r.get(4)?,
                created_at: r.get(5)?,
                acked: ack != 0,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn ack_event(&self, event_id: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE events SET acked = 1 WHERE id = ?1",
            params![event_id],
        )?;
        Ok(())
    }

    pub fn record_sample(
        &self,
        room_id: &str,
        zone_id: u32,
        ts: i64,
        vwc: Option<f64>,
        ec: Option<f64>,
    ) -> Result<()> {
        if vwc.is_none() && ec.is_none() {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO samples (room_id, zone_id, ts, vwc, ec) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![room_id, zone_id, ts, vwc, ec],
        )?;
        Ok(())
    }

    pub fn history_samples(&self, room_id: &str, hours: i64) -> Result<Vec<SamplePoint>> {
        let since = (Utc::now() - Duration::hours(hours.clamp(1, 720))).timestamp();
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT zone_id, ts, vwc, ec FROM samples
             WHERE room_id = ?1 AND ts >= ?2 ORDER BY ts ASC",
        )?;
        let rows = stmt.query_map(params![room_id, since], |r| {
            Ok(SamplePoint {
                zone_id: r.get(0)?,
                ts: r.get(1)?,
                vwc: r.get(2)?,
                ec: r.get(3)?,
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn prune_old_samples(&self) -> Result<()> {
        let cutoff = (Utc::now() - Duration::days(30)).timestamp();
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM samples WHERE ts < ?1", params![cutoff])?;
        Ok(())
    }
}
