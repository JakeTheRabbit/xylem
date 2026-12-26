use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use chrono::{DateTime, Local, Utc};
use serde_json::{Value, json};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::engine;
use crate::model::{
    AutonomyMode, BrainConfig, BrainRunRecord, BrainToolCallLog, Phase, PumpRole, RoomConfig,
    StagePreset,
};
use crate::safety::HardStop;
use crate::server::{AppState, RoomLiveView};
use crate::store::Store;

pub const BRAIN_CONFIG_KEY: &str = "brain_config";

/// The Grower Playbook shipped with this version. Edit `src/playbook/current.md`; when it changes,
/// keep the replaced text as `src/playbook/vN.md` and add it to `OLD_PLAYBOOKS`.
const PLAYBOOK: &str = include_str!("playbook/current.md");
const OLD_PLAYBOOKS: &[&str] = &[include_str!("playbook/v1.md")];

/// Model rounds in one run. The last one gets no tools, so a run always ends in an answer.
const MAX_ROUNDS: usize = 8;
/// Time the model itself may take. Time spent inside tools (a dose mixes for minutes) is not counted.
const MODEL_BUDGET: Duration = Duration::from_secs(120);
/// An alert that has not changed wakes the Brain less and less often, up to this gap.
const MAX_WAKE_GAP_MIN: i64 = 360;

pub fn default_playbook_md() -> String {
    PLAYBOOK.trim().to_string()
}

/// True for text a grower never changed: blank, or word for word a playbook Xylem shipped.
/// Those follow the current playbook. Anything a grower edited is theirs and is kept.
pub fn is_shipped_playbook(text: &str) -> bool {
    let norm = |t: &str| t.replace("\r\n", "\n").trim().to_string();
    let text = norm(text);
    text.is_empty() || text == norm(PLAYBOOK) || OLD_PLAYBOOKS.iter().any(|p| text == norm(p))
}

pub struct BrainEngine {
    http: reqwest::Client,
    in_flight: Mutex<HashSet<String>>,
    /// Per alert set: when it last woke the Brain, and how many times in a row.
    last_wake: Mutex<HashMap<String, (DateTime<Utc>, u32)>>,
}

impl BrainEngine {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(90))
            .build()
            .expect("building brain HTTP client");
        Self {
            http,
            in_flight: Mutex::new(HashSet::new()),
            last_wake: Mutex::new(HashMap::new()),
        }
    }

    /// Loads `BrainConfig` from SQLite, falling back to env vars (`XYLEM_AI_*`) for initial defaults
    /// and runtime API key injection without ever persisting secrets back out of env if unset.
    pub fn load_config(store: &Store) -> BrainConfig {
        let env_provider = std::env::var("XYLEM_AI_PROVIDER")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let env_model = std::env::var("XYLEM_AI_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let env_base = std::env::var("XYLEM_AI_BASE_URL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let env_key = std::env::var("XYLEM_AI_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let mut cfg = store
            .get_setting::<BrainConfig>(BRAIN_CONFIG_KEY)
            .ok()
            .flatten()
            .unwrap_or_else(|| BrainConfig {
                provider: env_provider.clone().unwrap_or_else(|| "anthropic".into()),
                model: env_model
                    .clone()
                    .unwrap_or_else(|| "claude-sonnet-4-5".into()),
                base_url: env_base.clone().unwrap_or_default(),
                api_key: env_key.clone().unwrap_or_default(),
                ..BrainConfig::default()
            });

        if cfg.api_key.trim().is_empty()
            && let Some(k) = env_key
        {
            cfg.api_key = k;
        }
        if is_shipped_playbook(&cfg.playbook_md) {
            cfg.playbook_md = default_playbook_md();
        }
        if cfg.provider != "anthropic" && cfg.provider != "openai_compatible" {
            cfg.provider = "anthropic".into();
        }
        cfg
    }

    pub async fn should_wake(&self, key: &str, debounce_min: u32, now: DateTime<Utc>) -> bool {
        let mut last = self.last_wake.lock().await;
        let (prev, wakes) = match last.get(key) {
            Some(&(prev, wakes)) => (Some(prev), wakes),
            None => (None, 0),
        };
        let first_gap = debounce_min.max(1) as i64;
        let gap = (first_gap << wakes.saturating_sub(1).min(10))
            .min(MAX_WAKE_GAP_MIN)
            .max(first_gap);
        if prev.is_some_and(|p| now - p < chrono::Duration::minutes(gap)) {
            return false;
        }
        last.insert(key.to_string(), (now, wakes + 1));
        true
    }

    /// The room has no alerts: the next one starts again at the shortest gap.
    pub async fn alerts_cleared(&self, room_id: &str) {
        let prefix = format!("{room_id}:");
        for (key, (_, wakes)) in self.last_wake.lock().await.iter_mut() {
            if key.starts_with(&prefix) {
                *wakes = 1;
            }
        }
    }

    pub async fn run_agent(
        &self,
        state: &Arc<AppState>,
        room_id: Option<&str>,
        trigger: &str,
        user_message: &str,
    ) -> Result<BrainRunRecord> {
        let cfg = Self::load_config(&state.store);
        if cfg.api_key.trim().is_empty() {
            bail!(
                "AI API key is not configured. Open Frontier Brain & Playbook settings to paste your key (or set ai_api_key in the add-on config)."
            );
        }

        let lock_key = room_id.unwrap_or("global").to_string();
        {
            let mut active = self.in_flight.lock().await;
            if active.contains(&lock_key) {
                bail!("A Brain run is already in progress for '{lock_key}'.");
            }
            active.insert(lock_key.clone());
        }

        let res = self
            .run_agent_inner(state, &cfg, room_id, trigger, user_message)
            .await;

        self.in_flight.lock().await.remove(&lock_key);
        res
    }

    async fn run_agent_inner(
        &self,
        state: &Arc<AppState>,
        cfg: &BrainConfig,
        room_id: Option<&str>,
        trigger: &str,
        user_message: &str,
    ) -> Result<BrainRunRecord> {
        let (autonomy_label, room_ctx) = {
            let rooms = state.rooms.read().await;
            if let Some(rid) = room_id
                && let Some(mr) = rooms.get(rid)
            {
                let eff_shadow = state.global_shadow || mr.config.shadow;
                (
                    format!(
                        "{}{}",
                        mr.config.autonomy.as_str(),
                        if eff_shadow { " (shadow)" } else { "" }
                    ),
                    format!(
                        "Active room focus: {} ({}), Autonomy: {}, Effective shadow: {}.",
                        mr.config.name,
                        mr.config.id,
                        mr.config.autonomy.as_str(),
                        eff_shadow
                    ),
                )
            } else {
                let ids: Vec<String> = rooms.keys().cloned().collect();
                (
                    "observe".into(),
                    format!("Rooms configured: [{}].", ids.join(", ")),
                )
            }
        };

        let system_prompt = format!(
            "You are Xylem Frontier Brain, an expert precision-irrigation agronomist and fault-forensics agent.\n\
             {room_ctx}\n\
             Trigger: {trigger}\n\
             Read live data with `get_room_dossier` and `get_ha_history` before you propose or do anything.\n\
             The built-in limits (autonomy, shadow, pump power check, dose caps, allowlist) always apply. `executed: false` means it did not happen.\n\n\
             ---\n{}{}",
            cfg.playbook_md,
            if cfg.site_notes_md.trim().is_empty() {
                String::new()
            } else {
                format!(
                    "\n\n---\n# Site notes\nFrom this site's grower. Where they disagree with the playbook, they win, except on safety.\n\n{}",
                    cfg.site_notes_md.trim()
                )
            }
        );

        let mut tool_logs = Vec::new();
        let started = Instant::now();
        let diagnosis = if cfg.provider == "openai_compatible" {
            self.run_openai_loop(
                state,
                cfg,
                &system_prompt,
                user_message,
                started,
                &mut tool_logs,
            )
            .await?
        } else {
            self.run_anthropic_loop(
                state,
                cfg,
                &system_prompt,
                user_message,
                started,
                &mut tool_logs,
            )
            .await?
        };

        let record = state.store.record_brain_run(
            room_id,
            trigger,
            &autonomy_label,
            &diagnosis,
            &tool_logs,
        )?;
        info!(
            room = room_id.unwrap_or("global"),
            trigger,
            tools = tool_logs.len(),
            "Brain run complete"
        );
        state.broadcast_state().await;
        Ok(record)
    }

    async fn run_anthropic_loop(
        &self,
        state: &Arc<AppState>,
        cfg: &BrainConfig,
        system_prompt: &str,
        user_message: &str,
        started: Instant,
        tool_logs: &mut Vec<BrainToolCallLog>,
    ) -> Result<String> {
        let base = if cfg.base_url.trim().is_empty() {
            "https://api.anthropic.com/v1"
        } else {
            cfg.base_url.trim().trim_end_matches('/')
        };
        let url = format!("{base}/messages");
        let tools = tool_schemas_anthropic();
        let mut messages = vec![json!({
            "role": "user",
            "content": user_message,
        })];
        let mut final_text = String::new();
        let mut tool_time = Duration::ZERO;

        for round in 1..=MAX_ROUNDS {
            let last_round =
                round == MAX_ROUNDS || started.elapsed().saturating_sub(tool_time) > MODEL_BUDGET;

            let body = json!({
                "model": cfg.model,
                "max_tokens": 4000,
                "system": system_prompt,
                "tools": tools,
                "tool_choice": { "type": if last_round { "none" } else { "auto" } },
                "messages": messages,
            });
            let resp = self
                .http
                .post(&url)
                .header("x-api-key", cfg.api_key.trim())
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .send()
                .await?;
            if !resp.status().is_success() {
                let code = resp.status();
                let text = resp.text().await.unwrap_or_default();
                bail!("Anthropic API returned {code}: {text}");
            }
            let payload = read_json(resp).await?;
            let content = payload
                .get("content")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut texts = Vec::new();
            let mut tool_uses = Vec::new();
            for block in &content {
                match block.get("type").and_then(|v| v.as_str()) {
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(|v| v.as_str()) {
                            texts.push(t.to_string());
                        }
                    }
                    Some("tool_use") => tool_uses.push(block.clone()),
                    _ => {}
                }
            }
            if !texts.is_empty() {
                final_text = texts.join("\n").trim().to_string();
            }

            let stop_reason = payload
                .get("stop_reason")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if last_round || tool_uses.is_empty() || stop_reason != "tool_use" {
                return Ok(if final_text.is_empty() {
                    "No text diagnosis returned.".into()
                } else {
                    final_text
                });
            }

            messages.push(json!({ "role": "assistant", "content": content }));
            let mut results = Vec::new();
            for tu in tool_uses {
                let id = tu
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let name = tu
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let input = tu.get("input").cloned().unwrap_or_else(|| json!({}));
                let tool_started = Instant::now();
                let (output, executed) = execute_tool(state, &name, &input).await;
                tool_time += tool_started.elapsed();
                tool_logs.push(BrainToolCallLog {
                    tool: name,
                    input,
                    output: output.clone(),
                    executed,
                });
                results.push(json!({
                    "type": "tool_result",
                    "tool_use_id": id,
                    "content": serde_json::to_string(&output).unwrap_or_else(|_| "{}".into()),
                }));
            }
            messages.push(json!({ "role": "user", "content": results }));
        }

        Ok(if final_text.is_empty() {
            "The model used every round without giving an answer.".into()
        } else {
            final_text
        })
    }

    async fn run_openai_loop(
        &self,
        state: &Arc<AppState>,
        cfg: &BrainConfig,
        system_prompt: &str,
        user_message: &str,
        started: Instant,
        tool_logs: &mut Vec<BrainToolCallLog>,
    ) -> Result<String> {
        let base = if cfg.base_url.trim().is_empty() {
            "https://api.openai.com/v1"
        } else {
            cfg.base_url.trim().trim_end_matches('/')
        };
        let url = format!("{base}/chat/completions");
        let tools = tool_schemas_openai();
        let mut messages = vec![
            json!({ "role": "system", "content": system_prompt }),
            json!({ "role": "user", "content": user_message }),
        ];
        let mut final_text = String::new();
        let mut tool_time = Duration::ZERO;

        for round in 1..=MAX_ROUNDS {
            let last_round =
                round == MAX_ROUNDS || started.elapsed().saturating_sub(tool_time) > MODEL_BUDGET;

            let body = json!({
                "model": cfg.model,
                "messages": messages,
                "tools": tools,
                "tool_choice": if last_round { "none" } else { "auto" },
                // Some gateways stream unless told not to, and a stream cannot be read as JSON.
                "stream": false,
            });
            let resp = self
                .http
                .post(&url)
                .bearer_auth(cfg.api_key.trim())
                .json(&body)
                .send()
                .await?;
            if !resp.status().is_success() {
                let code = resp.status();
                let text = resp.text().await.unwrap_or_default();
                bail!("OpenAI-compatible API returned {code}: {text}");
            }
            let payload = read_json(resp).await?;
            let Some(msg) = payload
                .get("choices")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|c| c.get("message"))
                .cloned()
            else {
                return Ok("No choices returned by AI endpoint.".into());
            };
            if let Some(txt) = msg.get("content").and_then(|v| v.as_str())
                && !txt.trim().is_empty()
            {
                final_text = txt.trim().to_string();
            }

            let tool_calls = msg
                .get("tool_calls")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            if last_round || tool_calls.is_empty() {
                return Ok(if final_text.is_empty() {
                    "No text diagnosis returned.".into()
                } else {
                    final_text
                });
            }

            messages.push(msg);
            for tc in tool_calls {
                let id = tc
                    .get("id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let func = tc.get("function").cloned().unwrap_or_else(|| json!({}));
                let name = func
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args_str = func
                    .get("arguments")
                    .and_then(|v| v.as_str())
                    .unwrap_or("{}");
                let input: Value = serde_json::from_str(args_str).unwrap_or_else(|_| json!({}));
                let tool_started = Instant::now();
                let (output, executed) = execute_tool(state, &name, &input).await;
                tool_time += tool_started.elapsed();
                tool_logs.push(BrainToolCallLog {
                    tool: name,
                    input,
                    output: output.clone(),
                    executed,
                });
                messages.push(json!({
                    "role": "tool",
                    "tool_call_id": id,
                    "content": serde_json::to_string(&output).unwrap_or_else(|_| "{}".into()),
                }));
            }
        }

        Ok(if final_text.is_empty() {
            "The model used every round without giving an answer.".into()
        } else {
            final_text
        })
    }
}

/// Reads a model reply, and says what came back when it is not JSON.
async fn read_json(resp: reqwest::Response) -> Result<Value> {
    let text = resp.text().await?;
    serde_json::from_str(&text).map_err(|e| {
        let start: String = text.chars().take(200).collect();
        anyhow::anyhow!("The AI endpoint did not reply with JSON ({e}). It sent: {start}")
    })
}

/// What the Brain is told about a room: the live view without the simulated curve and old tool logs,
/// plus the local clock, each row's dryback in both units, and what has been dosed today.
fn dossier(room: RoomLiveView, doses_today_ml: &BTreeMap<String, f64>) -> Value {
    let previous = room.latest_brain_run.as_ref().map(|r| {
        json!({
            "at": r.created_at, "trigger": r.trigger,
            "autonomy": r.autonomy, "diagnosis": r.diagnosis,
        })
    });
    let below_peak: Vec<Value> = room
        .zones
        .iter()
        .map(|z| match (z.runtime.peak_vwc_today, z.vwc) {
            (Some(peak), Some(vwc)) if peak > 1.0 => json!({
                "points": round2(peak - vwc),
                "relative_pct": round2((peak - vwc) / peak * 100.0),
            }),
            _ => Value::Null,
        })
        .collect();

    let mut v = serde_json::to_value(room).unwrap_or_default();
    if let Some(o) = v.as_object_mut() {
        o.remove("preview");
        o.remove("latest_brain_run");
        o.insert("previous_diagnosis".into(), json!(previous));
        o.insert("doses_today_ml".into(), json!(doses_today_ml));
        let now = Local::now();
        o.insert(
            "now".into(),
            json!({
                "local_time": now.format("%Y-%m-%d %H:%M").to_string(),
                "utc_offset": now.format("%:z").to_string(),
            }),
        );
    }
    if let Some(zones) = v.get_mut("zones").and_then(Value::as_array_mut) {
        for (zone, below) in zones.iter_mut().zip(below_peak) {
            zone["below_todays_peak"] = below;
        }
    }
    v
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "get_room_dossier",
            "description": "Read full live snapshot of a room: stage, autonomy, hard stops, alerts, primary/backup probes, tank level, peristaltic pumps, zones, recent shots, and recent events.",
            "input_schema": {
                "type": "object",
                "properties": { "room_id": { "type": "string" } },
                "required": ["room_id"]
            }
        }),
        json!({
            "name": "get_ha_history",
            "description": "Fetch downsampled Home Assistant Recorder history (up to 12 entities, 0.25-72h). ALWAYS use this before diagnosing low EC or dosing nutrients/pH.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "entity_ids": { "type": "array", "items": { "type": "string" } },
                    "hours": { "type": "number" }
                },
                "required": ["entity_ids", "hours"]
            }
        }),
        json!({
            "name": "read_ha_entity",
            "description": "Read the live state and attributes of any single Home Assistant entity.",
            "input_schema": {
                "type": "object",
                "properties": { "entity_id": { "type": "string" } },
                "required": ["entity_id"]
            }
        }),
        json!({
            "name": "dose_pump",
            "description": "Dose a single peristaltic pump through compiled physics guards (recirc watt interlock, single-dose cap, daily budget cap). Gated in Observe/shadow; Assisted allows Balance/pH Down <= 25 mL only.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "room_id": { "type": "string" },
                    "pump_id": { "type": "string" },
                    "ml": { "type": "number" },
                    "reason": { "type": "string" }
                },
                "required": ["room_id", "pump_id", "ml", "reason"]
            }
        }),
        json!({
            "name": "fire_shot",
            "description": "Fire a bounded irrigation shot on a specific zone. Autopilot + non-shadow + no active HardStop only.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "room_id": { "type": "string" },
                    "zone_id": { "type": "integer" },
                    "duration_s": { "type": "number" },
                    "reason": { "type": "string" }
                },
                "required": ["room_id", "zone_id", "duration_s", "reason"]
            }
        }),
        json!({
            "name": "adjust_recipe",
            "description": "Adjust Athena P1/P2/P3 parameters for a room. Autopilot only; never disarms the room or edits hardware bindings.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "room_id": { "type": "string" },
                    "stage": { "type": "string", "enum": ["veg", "stretch", "bulk", "finish", "custom"] },
                    "p1_delay_min": { "type": "integer" },
                    "p1_shot_pct": { "type": "number" },
                    "p1_interval_min": { "type": "integer" },
                    "p1_max_shots": { "type": "integer" },
                    "p2_trigger_db_pct": { "type": "number" },
                    "p2_shot_pct": { "type": "number" },
                    "p3_cutoff_min": { "type": "integer" },
                    "emergency_vwc_floor": { "type": "number" },
                    "reason": { "type": "string" }
                },
                "required": ["room_id", "reason"]
            }
        }),
        json!({
            "name": "ha_action",
            "description": "Operate one of the room's own recovery entities: hold_switches and fill_valve (turn_off only), refill_action, or sensor_node_restarts. Anything else is rejected. Autopilot only.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "room_id": { "type": "string" },
                    "entity_id": { "type": "string" },
                    "action": { "type": "string", "enum": ["turn_on", "turn_off", "trigger"] },
                    "reason": { "type": "string" }
                },
                "required": ["room_id", "entity_id", "action", "reason"]
            }
        }),
        json!({
            "name": "notify_grower",
            "description": "Send a concise phone notification via the room's notify_service (logged as a proposal in Observe or shadow mode).",
            "input_schema": {
                "type": "object",
                "properties": {
                    "room_id": { "type": "string" },
                    "title": { "type": "string" },
                    "message": { "type": "string" }
                },
                "required": ["room_id", "title", "message"]
            }
        }),
    ]
}

fn tool_schemas_anthropic() -> Vec<Value> {
    tool_definitions()
}

fn tool_schemas_openai() -> Vec<Value> {
    tool_definitions()
        .into_iter()
        .map(|d| {
            json!({
                "type": "function",
                "function": {
                    "name": d["name"],
                    "description": d["description"],
                    "parameters": d["input_schema"]
                }
            })
        })
        .collect()
}

pub fn is_entity_allowlisted_for_room(room: &RoomConfig, entity_id: &str) -> bool {
    let target = entity_id.trim();
    if target.is_empty() {
        return false;
    }
    if room
        .hard_stops
        .hold_switches
        .iter()
        .any(|h| h.trim() == target)
    {
        return true;
    }
    if room.chemistry.refill_action.as_deref().map(str::trim) == Some(target) {
        return true;
    }
    if room.chemistry.fill_valve.as_deref().map(str::trim) == Some(target) {
        return true;
    }
    if room
        .hardware
        .sensor_node_restarts
        .iter()
        .any(|s| s.trim() == target)
    {
        return true;
    }
    false
}

/// A fill valve left open floods the room and a hold left on starves it. The Brain has no timer to
/// come back and undo either, so it may only turn them off.
fn is_off_only(room: &RoomConfig, entity_id: &str) -> bool {
    let target = entity_id.trim();
    room.chemistry.fill_valve.as_deref().map(str::trim) == Some(target)
        || room
            .hard_stops
            .hold_switches
            .iter()
            .any(|h| h.trim() == target)
}

/// Executes one tool call through compiled Rust safety, autonomy, shadow, and allowlist guards.
/// Returns `(output_json, executed_flag)`.
pub async fn execute_tool(state: &Arc<AppState>, name: &str, input: &Value) -> (Value, bool) {
    match name {
        "get_room_dossier" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let snap = state.build_snapshot().await;
            if let Some(room) = snap.rooms.into_iter().find(|r| r.config.id == room_id) {
                let doses_today_ml = {
                    let rooms = state.rooms.read().await;
                    rooms
                        .get(room_id)
                        .filter(|mr| {
                            mr.runtime.daily_dose_day_key
                                == engine::now_photoperiod(&mr.config).grow_day_key
                        })
                        .map(|mr| mr.runtime.daily_dosed_ml.clone())
                        .unwrap_or_default()
                };
                (
                    json!({ "ok": true, "room": dossier(room, &doses_today_ml) }),
                    true,
                )
            } else {
                (
                    json!({ "ok": false, "error": format!("Room '{room_id}' not found") }),
                    false,
                )
            }
        }
        "get_ha_history" => {
            let entity_ids: Vec<String> = input
                .get("entity_ids")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            let hours = input.get("hours").and_then(|v| v.as_f64()).unwrap_or(12.0);
            match state.ha.fetch_history(&entity_ids, hours).await {
                Ok(hist) => (json!({ "ok": true, "history": hist }), true),
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), false),
            }
        }
        "read_ha_entity" => {
            let eid = input
                .get("entity_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            match state.ha.read_entity(eid).await {
                Ok(Some(st)) => (json!({ "ok": true, "entity": st }), true),
                Ok(None) => (json!({ "ok": false, "error": "Entity not found" }), false),
                Err(e) => (json!({ "ok": false, "error": e.to_string() }), false),
            }
        }
        "dose_pump" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let pump_id = input.get("pump_id").and_then(|v| v.as_str()).unwrap_or("");
            let ml = input.get("ml").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let reason = input.get("reason").and_then(|v| v.as_str()).unwrap_or("");

            let (room_cfg, eff_shadow, already_dosed) = {
                let mut rooms = state.rooms.write().await;
                let Some(mr) = rooms.get_mut(room_id) else {
                    return (json!({ "ok": false, "error": "Room not found" }), false);
                };
                let day_key = engine::now_photoperiod(&mr.config).grow_day_key;
                if mr.runtime.daily_dose_day_key != day_key {
                    mr.runtime.daily_dose_day_key = day_key;
                    mr.runtime.daily_dosed_ml.clear();
                }
                let dosed = mr
                    .runtime
                    .daily_dosed_ml
                    .get(pump_id)
                    .copied()
                    .unwrap_or(0.0);
                (
                    mr.config.clone(),
                    state.global_shadow || mr.config.shadow,
                    dosed,
                )
            };

            let Some(pump) = room_cfg.chemistry.pumps.iter().find(|p| p.id == pump_id) else {
                return (
                    json!({ "ok": false, "error": format!("Pump '{pump_id}' not found") }),
                    false,
                );
            };
            let is_ph = matches!(pump.role, PumpRole::BalancePhUp | PumpRole::PhDown);

            if eff_shadow || room_cfg.autonomy == AutonomyMode::Observe {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "reason": format!(
                            "Blocked in {} mode — proposed dosing {ml:.1} mL of {} ({reason})",
                            if eff_shadow { "shadow" } else { "observe" },
                            pump.name
                        )
                    }),
                    false,
                );
            }
            if room_cfg.autonomy == AutonomyMode::Assisted && (!is_ph || ml > 25.0) {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "reason": format!(
                            "Assisted mode allows only pH pumps (Balance/pH Down) <= 25 mL — proposed {ml:.1} mL of {} ({reason})",
                            pump.name
                        )
                    }),
                    false,
                );
            }

            match state
                .chemistry
                .dose_pump_with_recirc(
                    state.ha.as_ref(),
                    &state.actuator,
                    &room_cfg,
                    pump_id,
                    ml,
                    already_dosed,
                    true,
                    false,
                    None,
                )
                .await
            {
                Ok(report) => {
                    {
                        let mut rooms = state.rooms.write().await;
                        if let Some(mr) = rooms.get_mut(room_id) {
                            *mr.runtime
                                .daily_dosed_ml
                                .entry(pump_id.to_string())
                                .or_insert(0.0) += report.ml_dosed;
                            if let Some(p) = mr
                                .config
                                .chemistry
                                .pumps
                                .iter_mut()
                                .find(|p| p.id == pump_id)
                            {
                                p.stock_remaining_ml =
                                    (p.stock_remaining_ml - report.ml_dosed).max(0.0);
                            }
                            let _ = state.store.save_room(&mr.config, &mr.runtime);
                        }
                    }
                    let _ = state.store.record_event(
                        room_id,
                        "brain",
                        "BRAIN_DOSE",
                        &format!("{} — {}", report.summary, reason),
                    );
                    (json!({ "executed": true, "report": report }), true)
                }
                Err(e) => (json!({ "executed": false, "error": e.to_string() }), false),
            }
        }
        "fire_shot" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let zone_id = input.get("zone_id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let raw_dur = input
                .get("duration_s")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let reason = input
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Brain shot");

            let (room_cfg, zone_cfg, hard_stop, eff_shadow) = {
                let rooms = state.rooms.read().await;
                let Some(mr) = rooms.get(room_id) else {
                    return (
                        json!({ "executed": false, "error": "Room not found" }),
                        false,
                    );
                };
                let Some(z) = mr
                    .config
                    .hardware
                    .zones
                    .iter()
                    .find(|z| z.id == zone_id)
                    .cloned()
                else {
                    return (
                        json!({ "executed": false, "error": "Zone not found" }),
                        false,
                    );
                };
                (
                    mr.config.clone(),
                    z,
                    mr.last_hard_stop.clone(),
                    state.global_shadow || mr.config.shadow,
                )
            };

            if eff_shadow || room_cfg.autonomy != AutonomyMode::Autopilot {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "reason": format!(
                            "fire_shot requires Autopilot + non-shadow (room is {}{})",
                            room_cfg.autonomy.as_str(),
                            if eff_shadow { " shadow" } else { "" }
                        )
                    }),
                    false,
                );
            }
            if let Some(hs) = hard_stop {
                return (
                    json!({
                        "executed": false,
                        "error": format!("HardStop active: {}", hs.summary())
                    }),
                    false,
                );
            }
            if state.actuator.is_room_busy(room_id).await {
                return (
                    json!({ "executed": false, "error": "Room pump is currently busy" }),
                    false,
                );
            }

            let dur_s = raw_dur.clamp(5.0, room_cfg.hardware.max_shot_sec.max(5) as f64);
            let ml_per_s =
                (room_cfg.flow_lph_per_plant * zone_cfg.flow_multiplier * 1000.0) / 3600.0;
            let ml = dur_s * ml_per_s;
            let vwc_before = zone_cfg.vwc_sensor.as_deref().and_then(|eid| {
                state
                    .ha_states
                    .try_read()
                    .ok()
                    .and_then(|m| m.get(eid).and_then(|s| s.as_f64()))
            });
            let st_clone = Arc::clone(state);
            let reason_owned = format!("Brain: {reason}");
            tokio::spawn(async move {
                st_clone
                    .run_shot_task(
                        room_cfg,
                        zone_cfg,
                        Phase::P2Maintain,
                        reason_owned,
                        dur_s,
                        ml,
                        false,
                        vwc_before,
                        false,
                    )
                    .await;
            });
            (
                json!({
                    "executed": true,
                    "status": "started",
                    "zone_id": zone_id,
                    "duration_s": dur_s,
                    "target_ml": (ml * 10.0).round() / 10.0
                }),
                true,
            )
        }
        "adjust_recipe" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let reason = input
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("Brain adjustment");
            let mut rooms = state.rooms.write().await;
            let Some(mr) = rooms.get_mut(room_id) else {
                return (
                    json!({ "executed": false, "error": "Room not found" }),
                    false,
                );
            };
            if mr.config.autonomy != AutonomyMode::Autopilot {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "reason": format!(
                            "adjust_recipe requires Autopilot (room is {}) — proposed: {reason}",
                            mr.config.autonomy.as_str()
                        )
                    }),
                    false,
                );
            }

            let mut candidate = mr.config.clone();
            if let Some(s) = input.get("stage").and_then(|v| v.as_str()) {
                let stage = match s {
                    "veg" => Some(StagePreset::Veg),
                    "stretch" => Some(StagePreset::Stretch),
                    "bulk" => Some(StagePreset::Bulk),
                    "finish" => Some(StagePreset::Finish),
                    "custom" => Some(StagePreset::Custom),
                    _ => None,
                };
                if let Some(st_preset) = stage {
                    candidate.strategy.stage = st_preset;
                }
            }
            if let Some(v) = input.get("p1_delay_min").and_then(|v| v.as_u64()) {
                candidate.strategy.p1_delay_min = (v as u32).clamp(0, 360);
            }
            if let Some(v) = input.get("p1_shot_pct").and_then(|v| v.as_f64()) {
                candidate.strategy.p1_shot_pct = v.clamp(0.5, 10.0);
            }
            if let Some(v) = input.get("p1_interval_min").and_then(|v| v.as_u64()) {
                candidate.strategy.p1_interval_min = (v as u32).clamp(5, 120);
            }
            if let Some(v) = input.get("p1_max_shots").and_then(|v| v.as_u64()) {
                candidate.strategy.p1_max_shots = (v as u32).clamp(1, 24);
            }
            if let Some(v) = input.get("p2_trigger_db_pct").and_then(|v| v.as_f64()) {
                candidate.strategy.p2_trigger_db_pct = v.clamp(0.0, 20.0);
            }
            if let Some(v) = input.get("p2_shot_pct").and_then(|v| v.as_f64()) {
                candidate.strategy.p2_shot_pct = v.clamp(0.5, 8.0);
            }
            if let Some(v) = input.get("p3_cutoff_min").and_then(|v| v.as_u64()) {
                candidate.strategy.p3_cutoff_min = (v as u32).clamp(0, 600);
            }
            if let Some(v) = input.get("emergency_vwc_floor").and_then(|v| v.as_f64()) {
                candidate.strategy.emergency_vwc_floor = v.clamp(0.0, 55.0);
            }
            if let Err(err) = candidate.validate() {
                return (json!({ "executed": false, "error": err }), false);
            }

            mr.config.strategy = candidate.strategy;
            let _ = state.store.save_room(&mr.config, &mr.runtime);
            let _ = state.store.record_event(
                room_id,
                "brain",
                "BRAIN_RECIPE",
                &format!("Updated Athena recipe: {reason}"),
            );
            (
                json!({ "executed": true, "strategy": mr.config.strategy }),
                true,
            )
        }
        "ha_action" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let eid = input
                .get("entity_id")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let action = input.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let reason = input.get("reason").and_then(|v| v.as_str()).unwrap_or("");

            let (room_cfg, eff_shadow) = {
                let rooms = state.rooms.read().await;
                let Some(mr) = rooms.get(room_id) else {
                    return (
                        json!({ "executed": false, "error": "Room not found" }),
                        false,
                    );
                };
                (mr.config.clone(), state.global_shadow || mr.config.shadow)
            };

            if !is_entity_allowlisted_for_room(&room_cfg, eid) {
                return (
                    json!({
                        "executed": false,
                        "error": format!("Entity '{eid}' is NOT in room '{room_id}' recovery allowlist")
                    }),
                    false,
                );
            }
            if action != "turn_off" && is_off_only(&room_cfg, eid) {
                return (
                    json!({
                        "executed": false,
                        "error": format!("'{eid}' can only be turned off: nothing would turn it back off later")
                    }),
                    false,
                );
            }
            if eff_shadow || room_cfg.autonomy != AutonomyMode::Autopilot {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "reason": format!(
                            "ha_action requires Autopilot + non-shadow — proposed {action} on {eid} ({reason})"
                        )
                    }),
                    false,
                );
            }

            let res = match action {
                "turn_on" => state.ha.set_switch(eid, true).await,
                "turn_off" => state.ha.set_switch(eid, false).await,
                "trigger" => state.ha.trigger_entity(eid).await,
                other => Err(anyhow::anyhow!("Unknown action '{other}'")),
            };
            match res {
                Ok(()) => {
                    let _ = state.store.record_event(
                        room_id,
                        "brain",
                        "BRAIN_HA_ACTION",
                        &format!("{action} {eid} — {reason}"),
                    );
                    (
                        json!({ "executed": true, "entity_id": eid, "action": action }),
                        true,
                    )
                }
                Err(e) => {
                    warn!(room = room_id, entity = eid, "Brain ha_action failed: {e}");
                    (json!({ "executed": false, "error": e.to_string() }), false)
                }
            }
        }
        "notify_grower" => {
            let room_id = input.get("room_id").and_then(|v| v.as_str()).unwrap_or("");
            let title = input
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("Xylem Brain");
            let message = input.get("message").and_then(|v| v.as_str()).unwrap_or("");

            let (autonomy, notify_svc, eff_shadow) = {
                let rooms = state.rooms.read().await;
                let Some(mr) = rooms.get(room_id) else {
                    return (
                        json!({ "executed": false, "error": "Room not found" }),
                        false,
                    );
                };
                (
                    mr.config.autonomy,
                    mr.config.alerts.notify_service.clone(),
                    state.global_shadow || mr.config.shadow,
                )
            };

            let _ = state.store.record_event(
                room_id,
                "brain",
                "BRAIN_ALERT",
                &format!("{title}: {message}"),
            );

            if eff_shadow || autonomy == AutonomyMode::Observe {
                return (
                    json!({
                        "executed": false,
                        "status": "proposed",
                        "title": title,
                        "message": message,
                        "note": "Logged in Xylem feed (phone push suppressed in Observe/shadow mode)"
                    }),
                    false,
                );
            }

            if let Some(svc) = notify_svc.filter(|s| !s.trim().is_empty()) {
                match state.ha.send_notification(&svc, title, message).await {
                    Ok(()) => (json!({ "executed": true, "service": svc }), true),
                    Err(e) => (json!({ "executed": false, "error": e.to_string() }), false),
                }
            } else {
                (
                    json!({ "executed": false, "status": "no_notify_service_configured" }),
                    false,
                )
            }
        }
        _ => (
            json!({ "executed": false, "error": format!("Unknown tool '{name}'") }),
            false,
        ),
    }
}

/// Checks if any room hard-stop matches (used by manual tests/dossiers).
#[allow(dead_code)]
pub fn hard_stop_is_empty(hs: &Option<HardStop>) -> bool {
    hs.is_none()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actuator::Actuator;
    use crate::chemistry::ChemistryEngine;
    use crate::ha::{DemoHaClient, HaBackend};
    use crate::safety::SafetyMonitor;
    use crate::server::ManagedRoom;
    use tokio::sync::{RwLock, broadcast};

    async fn test_app_state(autonomy: AutonomyMode, shadow: bool) -> Arc<AppState> {
        let store = Arc::new(Store::open(":memory:").unwrap());
        let ha: Arc<dyn HaBackend> = Arc::new(DemoHaClient::new_seeded());
        let mut room = crate::seed_demo_room();
        room.shadow = shadow;
        room.autonomy = autonomy;
        let rt = crate::model::RoomRuntimeState::default();
        store.save_room(&room, &rt).unwrap();

        let mut map = BTreeMap::new();
        map.insert(
            room.id.clone(),
            ManagedRoom {
                config: room,
                runtime: rt,
                last_evals: BTreeMap::new(),
                last_hard_stop: None,
                last_alerts: Vec::new(),
            },
        );
        let (tx, _) = broadcast::channel(16);
        let st = Arc::new(AppState {
            global_shadow: shadow,
            store,
            ha,
            actuator: Arc::new(Actuator::new()),
            chemistry: Arc::new(ChemistryEngine::new()),
            brain: Arc::new(BrainEngine::new()),
            safety: Mutex::new(SafetyMonitor::default()),
            rooms: RwLock::new(map),
            ha_states: RwLock::new(HashMap::new()),
            tx,
        });
        st.tick_once(false).await;
        st
    }

    #[tokio::test]
    async fn observe_mode_refuses_all_mutating_tools_and_logs_proposal() {
        let st = test_app_state(AutonomyMode::Observe, false).await;

        let (out1, ex1) = execute_tool(
            &st,
            "dose_pump",
            &json!({ "room_id": "f2", "pump_id": "balance", "ml": 15.0, "reason": "pH 5.4" }),
        )
        .await;
        assert!(!ex1);
        assert_eq!(out1["status"], "proposed");

        let (out2, ex2) = execute_tool(
            &st,
            "adjust_recipe",
            &json!({ "room_id": "f2", "p1_shot_pct": 4.0, "reason": "deeper ramp" }),
        )
        .await;
        assert!(!ex2);
        assert_eq!(out2["status"], "proposed");

        let (out3, ex3) = execute_tool(
            &st,
            "ha_action",
            &json!({ "room_id": "f2", "entity_id": "input_boolean.f2_dosing_hold", "action": "turn_off", "reason": "zombie hold" }),
        )
        .await;
        assert!(!ex3);
        assert_eq!(out3["status"], "proposed");

        let (out4, ex4) = execute_tool(
            &st,
            "fire_shot",
            &json!({ "room_id": "f2", "zone_id": 1, "duration_s": 30, "reason": "test" }),
        )
        .await;
        assert!(!ex4);
        assert_eq!(out4["status"], "proposed");
    }

    #[tokio::test]
    async fn assisted_mode_allows_small_ph_trim_but_blocks_macro_dose_and_ha_action() {
        let st = test_app_state(AutonomyMode::Assisted, false).await;

        // Macro dose blocked in Assisted
        let (out_macro, ex_macro) = execute_tool(
            &st,
            "dose_pump",
            &json!({ "room_id": "f2", "pump_id": "core", "ml": 50.0, "reason": "low EC" }),
        )
        .await;
        assert!(!ex_macro);
        assert_eq!(out_macro["status"], "proposed");

        // Oversized pH trim (> 25 mL) blocked in Assisted
        let (out_big_ph, ex_big_ph) = execute_tool(
            &st,
            "dose_pump",
            &json!({ "room_id": "f2", "pump_id": "balance", "ml": 30.0, "reason": "low pH" }),
        )
        .await;
        assert!(!ex_big_ph);
        assert_eq!(out_big_ph["status"], "proposed");

        // ha_action blocked in Assisted even when entity is allowlisted
        let (out_ha, ex_ha) = execute_tool(
            &st,
            "ha_action",
            &json!({ "room_id": "f2", "entity_id": "input_boolean.f2_dosing_hold", "action": "turn_off", "reason": "stuck" }),
        )
        .await;
        assert!(!ex_ha);
        assert_eq!(out_ha["status"], "proposed");
    }

    #[tokio::test]
    async fn ha_action_rejects_entity_outside_room_allowlist_even_in_autopilot() {
        let st = test_app_state(AutonomyMode::Autopilot, false).await;
        let (out, ex) = execute_tool(
            &st,
            "ha_action",
            &json!({
                "room_id": "f2",
                "entity_id": "switch.unlisted_garage_door",
                "action": "turn_on",
                "reason": "oops"
            }),
        )
        .await;
        assert!(!ex);
        assert!(out["error"].as_str().unwrap().contains("allowlist"));
    }

    #[test]
    fn an_unedited_old_playbook_is_replaced_and_an_edited_one_is_kept() {
        let store = Store::open(":memory:").unwrap();
        let load_with = |text: &str| {
            let cfg = BrainConfig {
                playbook_md: text.into(),
                ..BrainConfig::default()
            };
            store.set_setting(BRAIN_CONFIG_KEY, &cfg).unwrap();
            BrainEngine::load_config(&store).playbook_md
        };
        for old in OLD_PLAYBOOKS {
            assert_eq!(load_with(old), default_playbook_md());
            assert_eq!(load_with(&old.replace('\n', "\r\n")), default_playbook_md());
            let edited = format!("{old}\nMy own rule.");
            assert_eq!(load_with(&edited), edited);
        }
        assert_eq!(load_with(""), default_playbook_md());
    }

    #[test]
    fn the_playbook_names_every_alert_and_only_real_settings() {
        let playbook = default_playbook_md();
        let safety = include_str!("safety.rs");
        for code in safety.split("code: \"").skip(1) {
            let code = code.split('"').next().unwrap();
            assert!(playbook.contains(&format!("`{code}`")), "{code} is missing");
        }
        let schema = serde_json::to_string(&tool_definitions()).unwrap();
        for lever in [
            "p1_delay_min",
            "p1_interval_min",
            "p1_max_shots",
            "p2_trigger_db_pct",
            "p3_cutoff_min",
            "emergency_vwc_floor",
        ] {
            assert!(playbook.contains(&format!("`{lever}`")) && schema.contains(lever));
        }
    }

    #[tokio::test]
    async fn an_unchanged_alert_wakes_less_often_until_it_clears() {
        let brain = BrainEngine::new();
        let start = Utc::now();
        let mut wakes = Vec::new();
        for min in 0..(24 * 60) {
            let now = start + chrono::Duration::minutes(min);
            if brain.should_wake("f1:VWC_OFFLINE", 15, now).await {
                wakes.push(min);
            }
        }
        assert_eq!(wakes, [0, 15, 45, 105, 225, 465, 825, 1185]);

        // A different alert is new, so it is not held back.
        let now = start + chrono::Duration::minutes(1186);
        assert!(brain.should_wake("f1:LOW_TANK", 15, now).await);
        // After a clear spell the first alert is back to the short gap.
        brain.alerts_cleared("f1").await;
        let now = start + chrono::Duration::minutes(1201);
        assert!(brain.should_wake("f1:VWC_OFFLINE", 15, now).await);
    }

    #[tokio::test]
    async fn dossier_drops_the_simulation_and_adds_clock_and_dryback() {
        let st = test_app_state(AutonomyMode::Observe, true).await;
        st.store
            .record_brain_run(Some("f2"), "user_chat", "observe", "All good.", &[])
            .unwrap();
        let (out, ok) = execute_tool(&st, "get_room_dossier", &json!({ "room_id": "f2" })).await;
        assert!(ok);
        let room = &out["room"];
        assert!(room.get("preview").is_none() && room.get("latest_brain_run").is_none());
        assert_eq!(room["previous_diagnosis"]["diagnosis"], "All good.");
        assert!(room["previous_diagnosis"].get("tools").is_none());
        assert!(room["now"]["local_time"].is_string() && room["now"]["utc_offset"].is_string());
        assert!(room["zones"][0].get("below_todays_peak").is_some());
    }

    #[tokio::test]
    async fn holds_and_fill_valves_can_only_be_turned_off() {
        let st = test_app_state(AutonomyMode::Autopilot, false).await;
        let fill = "switch.test_fill_valve";
        st.rooms
            .write()
            .await
            .get_mut("f2")
            .unwrap()
            .config
            .chemistry
            .fill_valve = Some(fill.into());
        let hold = "input_boolean.f2_dosing_hold";
        for (entity, action) in [(fill, "turn_on"), (fill, "trigger"), (hold, "turn_on")] {
            let input =
                json!({ "room_id": "f2", "entity_id": entity, "action": action, "reason": "t" });
            let (out, ex) = execute_tool(&st, "ha_action", &input).await;
            assert!(!ex, "{action} {entity}");
            assert!(
                out["error"]
                    .as_str()
                    .unwrap()
                    .contains("only be turned off")
            );
        }
        let input =
            json!({ "room_id": "f2", "entity_id": hold, "action": "turn_off", "reason": "t" });
        assert!(execute_tool(&st, "ha_action", &input).await.1);
    }

    /// A stand-in AI endpoint that, like some gateways, streams unless `stream` is false. It keeps
    /// asking for tools until it is told it may not.
    #[tokio::test]
    async fn openai_run_asks_for_plain_json_and_always_ends_in_an_answer() {
        use axum::{Json, Router, response::IntoResponse, routing::post};
        let app = Router::new().route(
            "/chat/completions",
            post(|Json(body): Json<Value>| async move {
                if body["stream"] != false {
                    return "data: {}\n\ndata: [DONE]\n".into_response();
                }
                let message = if body["tool_choice"] == "none" {
                    let system = body["messages"][0]["content"].as_str().unwrap();
                    json!({ "role": "assistant", "content": format!("notes seen: {}", system.contains("Row 3 reads low")) })
                } else {
                    json!({ "role": "assistant", "content": null, "tool_calls": [{
                        "id": "1", "type": "function",
                        "function": { "name": "get_room_dossier", "arguments": "{\"room_id\":\"f2\"}" }
                    }]})
                };
                Json(json!({ "choices": [{ "message": message }] })).into_response()
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let st = test_app_state(AutonomyMode::Observe, true).await;
        let cfg = BrainConfig {
            provider: "openai_compatible".into(),
            api_key: "k".into(),
            base_url,
            site_notes_md: "Row 3 reads low.".into(),
            ..BrainConfig::default()
        };
        st.store.set_setting(BRAIN_CONFIG_KEY, &cfg).unwrap();
        let run = st
            .brain
            .run_agent(&st, Some("f2"), "user_chat", "check")
            .await
            .unwrap();
        assert_eq!(run.diagnosis, "notes seen: true");
        assert_eq!(run.tools.len(), MAX_ROUNDS - 1);
    }

    #[test]
    fn brain_config_masked_never_exposes_raw_api_key() {
        let cfg = BrainConfig {
            api_key: "sk-ant-secret-key-9876".into(),
            ..BrainConfig::default()
        };
        let view = cfg.to_view();
        let json_str = serde_json::to_string(&view).unwrap();
        assert!(!json_str.contains("sk-ant-secret-key"));
        assert!(view.api_key_configured);
        assert_eq!(view.api_key_hint.as_deref(), Some("...9876"));
    }
}
